#!/usr/bin/env python3
# port/tools/perf/bench-memory.swift for Linux, used by port/tools/perf/bench:
#   <bin> watch <pid> <cpu log>: samples the process tree under <pid> until SIGTERM, then prints one line
#     "<peak tree anonymous> <peak tree RSS> <sum of per-process peak RSS> <settled Pss> <settled anonymous> <settled RSS>
#      (MiB) <max swap MiB> <inotify watches> <fs.inotify.max_user_watches> <max 1-min load>"
#     and one "<pid> <Pss MiB>" line per process of the tree at SIGTERM. Each scan adds a line
#     "<epoch s> <CPU s of every process the tree had so far, exited ones too>" to <cpu log>.
#   <bin> ready <cpu log> <epoch s>: prints the start of the first 2 s from <epoch s> on in which the tree used under 10%
#     of a core in every 0.5 s, and the CPU time at it; exit 1 while the log has none.
#   <bin> selftest: checks the tree, CPU and ready bookkeeping on made-up samples and the readers on this process.
# A scan every 50 ms reads /proc/<pid>/status, whose counters cost the app nothing. smaps_rollup walks the page tables
# under the app's mmap lock, so it is read once, at SIGTERM.
import ctypes
import glob
import os
import signal
import sys
import time


def read(path):
    try:
        with open(path) as file:
            return file.read()
    except (FileNotFoundError, ProcessLookupError):
        return ''


# "<name>: <n> kB" lines of status, smaps_rollup and meminfo, in KiB.
def kib(text):
    fields = (line.split() for line in text.splitlines())
    return {field[0][:-1]: int(field[1]) for field in fields if len(field) == 3 and field[2] == 'kB'}


# {(pid, start time): (parent pid, own CPU s, CPU s of the children it waited for)}; the start time tells a reused pid from
# its first owner. The waited-for part has a git that lived between two scans.
def list_processes():
    listed = {}
    for path in glob.iglob('/proc/[0-9]*/stat'):
        if text := read(path):
            fields = text[text.rindex(')') + 2:].split()
            user, system, waited_user, waited_system = (int(field) / os.sysconf('SC_CLK_TCK') for field in fields[11:15])
            listed[int(path.split('/')[2]), int(fields[19])] = int(fields[1]), user + system, waited_user + waited_system
    return listed


# The members still listed and every process below them. A member stays after its parent exits, until it exits itself.
def grow(members, listed):
    members = members & listed.keys()
    while True:
        pids = {pid for pid, _ in members}
        children = {key for key, (parent, *_) in listed.items() if parent in pids} - members
        if not children:
            return members
        members |= children


# The CPU time of the members that exited since the last scan, less what the ones still there got by waiting for them.
def orphaned_cpu(before, after):
    exited = sum(own + waited for key, (_, own, waited) in before.items() if key not in after)
    collected = sum(waited - before[key][2] for key, (_, _, waited) in after.items() if key in before)
    return max(0, exited - collected)


def ready(samples, shown):
    samples = [sample for sample in samples if sample[0] >= shown]
    start = 0
    for index, (at, cpu) in enumerate(samples):
        # The 0.5 s that begin at this sample; the log does not hold them all yet.
        end = next((sample for sample in samples[index:] if sample[0] - at >= 0.5), None)
        if end is None:
            return None
        if end[1] - cpu >= 0.1 * (end[0] - at):
            start = index + 1
        elif at - samples[start][0] >= 1.5:
            return samples[start]
    return None


def watches(pid):
    return sum(read(path).count('inotify wd:') for path in glob.iglob(f'/proc/{pid}/fdinfo/*'))


def mib(kibibytes):
    return round(kibibytes / 1024)


def watch(root, cpu_log):
    members = {key for key in list_processes() if key[0] == root}
    if not members:
        sys.exit(f'bench-memory: no process {root}')
    bench = os.getppid()
    stop_requested = []
    signal.signal(signal.SIGTERM, lambda *_: stop_requested.append(True))
    peak_anonymous = peak_rss = peak_swap = peak_load = exited_cpu = 0
    process_peaks = {}
    tree = {}
    log = open(cpu_log, 'w', buffering=1)
    while True:
        # Read before the scan: the last scan then has the children born until SIGTERM. An interrupted bench is gone.
        stopping = stop_requested or os.getppid() != bench
        listed = list_processes()
        members = grow(members, listed)
        before, tree = tree, {key: listed[key] for key in members}
        exited_cpu += orphaned_cpu(before, tree)
        log.write(f'{time.time():.3f} {exited_cpu + sum(own + waited for _, own, waited in tree.values()):.4f}\n')
        status = {key: kib(read(f'/proc/{key[0]}/status')) for key in members}
        for key, fields in status.items():
            process_peaks[key] = max(process_peaks.get(key, 0), fields.get('VmHWM', 0))
        peak_anonymous = max(peak_anonymous, sum(fields.get('RssAnon', 0) for fields in status.values()))
        peak_rss = max(peak_rss, sum(fields.get('VmRSS', 0) for fields in status.values()))
        machine = kib(read('/proc/meminfo'))
        peak_swap = max(peak_swap, machine['SwapTotal'] - machine['SwapFree'])
        peak_load = max(peak_load, os.getloadavg()[0])
        if stopping:
            break
        time.sleep(0.05)
    settled = {pid: kib(read(f'/proc/{pid}/smaps_rollup')) for pid, _ in members}

    def total(name):
        return mib(sum(fields.get(name, 0) for fields in settled.values()))

    print(mib(peak_anonymous), mib(peak_rss), mib(sum(process_peaks.values())), total('Pss'), total('Anonymous'), total('Rss'),
          mib(peak_swap), sum(watches(pid) for pid in settled), read('/proc/sys/fs/inotify/max_user_watches').strip(),
          round(peak_load, 1))
    for pid, fields in settled.items():
        print(pid, mib(fields.get('Pss', 0)))


def selftest():
    root, child, git, grandchild, stranger, reused = (10, 1), (11, 2), (12, 3), (13, 4), (20, 5), (12, 9)
    members = grow({root}, {grandchild: (11, 0), root: (1, 0), child: (10, 0), git: (11, 0), stranger: (1, 0)})
    assert members == {root, child, git, grandchild}
    # git and child exit: init adopts grandchild, which stays, and an unrelated process gets git's pid.
    members = grow(members, {root: (1, 0), grandchild: (1, 0), reused: (1, 0), stranger: (1, 0)})
    assert members == {root, grandchild}
    # root waited for child. Nobody of the tree waited for grandchild.
    assert orphaned_cpu({root: (1, 1.0, 0), child: (10, 2.0, 0)}, {root: (1, 1.0, 2.0)}) == 0
    assert orphaned_cpu({root: (1, 1.0, 0), grandchild: (1, 0.5, 0)}, {root: (1, 1.0, 0)}) == 0.5
    family = {root: (1, 1.0, 0), child: (10, 2.0, 0), grandchild: (11, 3.0, 0)}
    # child waited for grandchild and root for child, then child exits without waiting for grandchild.
    assert orphaned_cpu(family, {root: (1, 1.0, 5.0)}) == 0
    assert orphaned_cpu(family, {root: (1, 1.0, 2.0)}) == 3.0
    # A full core until 1.0 s, then idle but for 0.1 s of work at 2.0 s: 2 s of quiet begin after that, not at 1.0 s.
    samples = [(tick * 0.05, min(tick * 0.05, 1) + min(max(tick * 0.05 - 2, 0), 0.1)) for tick in range(101)]
    quiet = ready(samples, 0.5)
    assert 2 < quiet[0] < 2.15 and quiet[1] > 1.04
    assert ready(samples[:75], 0.5) is None
    assert ready(samples, 2.5)[0] == 2.5
    # Work in the last 0.05 s of the 2 s.
    assert ready([(tick * 0.05, 0 if tick < 40 else 0.1) for tick in range(101)], 0)[0] == 2
    assert kib('Name:\tcat\nVmHWM:\t    2048 kB\nThreads:\t1\n') == {'VmHWM': 2048}
    me = os.getpid()
    assert me in {pid for pid, _ in list_processes()}
    assert kib(read(f'/proc/{me}/smaps_rollup'))['Pss'] > 0 and kib(read(f'/proc/{me}/status'))['VmHWM'] > 0
    libc = ctypes.CDLL(None)
    libc.inotify_add_watch(libc.inotify_init(), b'/', 0x100)
    assert watches(me) == 1
    print('bench-memory selftest: ok')


if sys.argv[1:] == ['selftest']:
    selftest()
elif sys.argv[1:2] == ['watch']:
    watch(int(sys.argv[2]), sys.argv[3])
elif sys.argv[1:2] == ['ready']:
    # The last line can be half written.
    lines = read(sys.argv[2]).split('\n')[:-1]
    quiet = ready([tuple(map(float, line.split())) for line in lines], float(sys.argv[3]))
    if quiet is None:
        sys.exit(1)
    print(f'{quiet[0]:.3f} {quiet[1]:.2f}')
else:
    sys.exit('usage: bench-memory watch <pid> <cpu log> | ready <cpu log> <epoch s> | selftest')
