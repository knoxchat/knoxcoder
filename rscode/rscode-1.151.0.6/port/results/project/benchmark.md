# Benchmark

## RSCode 1.151.0.5

Median of five measured runs per editor after one warm-up, on December 20, 2026, using an Apple M1 Max Mac Studio with 32 GiB of RAM and macOS 27.3. The locally packaged, ad-hoc-signed arm64 build from `fe776d60824`, VS Code 1.151.1, Zed 1.33.0, Winc 0.3.978 and Wu 1.8.0 opened the VS Code 1.151.0 checkout in rotation with separate profiles, AI features disabled and a warm file cache. `port/tools/perf/bench` measured each process tree for 90 seconds. One-minute load ranged from 13.3 to 84.1 under concurrent background activity on the host. Peak memory pressure level was 1.

```tsv
app	metric	median	samples
rscode	window_s	1.22	2.41 2.45 1.14 1.22 1.11
rscode	ready_s	2.46	4.25 4.96 2.29 2.46 2.30
rscode	cpu_s	2.07	2.57 2.07 2.10 1.99 1.80
rscode	idle_pct	0.1	0.1 0.1 0.1 0.3 0.3
rscode	exthost_mib	85	83 85 83 85 86
rscode	quit_s	0.22	0.11 0.36 0.25 0.22 0.11
rscode	peak_footprint_mib	240	244 231 240 235 240
rscode	peak_rss_mib	348	357 348 356 342 340
rscode	process_peaks_footprint_mib	376	386 366 374 379 376
rscode	process_peaks_rss_mib	642	643 642 633 649 614
rscode	footprint_mib	223	229 211 223 211 234
rscode	rss_mib	322	330 199 322 323 181
rscode	pressure_level	1	1 1 1 1 1
rscode	compressor_mib	5167	3473 5167 4140 5307 9407
rscode	swap_mib	891	939 931 891 883 883
rscode	load	49.7	39.0 61.9 56.8 46.4 49.7
vscode	window_s	3.29	2.99 3.29 3.80 3.86 2.54
vscode	ready_s	14.40	14.40 16.07 15.75 13.49 13.71
vscode	cpu_s	10.77	10.90 11.24 10.77 10.47 10.08
vscode	idle_pct	0.6	2.6 0.3 0.6 0.3 3.9
vscode	exthost_mib	107	109 108 107 107 105
vscode	quit_s	1.16	0.44 1.62 0.85 6.66 1.16
vscode	peak_footprint_mib	1210	1237 1258 1203 1188 1210
vscode	peak_rss_mib	1979	1833 1974 1979 2003 2012
vscode	process_peaks_footprint_mib	1599	1599 1642 1572 1620 1585
vscode	process_peaks_rss_mib	2451	2400 2447 2451 2477 2508
vscode	footprint_mib	730	764 730 716 713 807
vscode	rss_mib	1373	1180 1373 1034 1501 1656
vscode	pressure_level	1	1 1 1 1 1
vscode	compressor_mib	5654	6296 4802 5654 5054 6518
vscode	swap_mib	891	939 931 891 883 883
vscode	load	43.7	25.3 66.0 44.7 33.3 43.7
zed	window_s	3.35	2.07 3.91 0.88 3.82 3.35
zed	ready_s	4.57	3.78 6.97 2.56 8.86 4.57
zed	cpu_s	2.43	2.11 2.51 2.33 2.43 2.55
zed	idle_pct	0.3	0.4 0.2 0.3 0.3 0.3
zed	exthost_mib	0	0 0 0 0 0
zed	quit_s	0.34	0.31 0.34 0.36 0.33 0.42
zed	peak_footprint_mib	200	190 187 212 207 200
zed	peak_rss_mib	269	269 270 270 267 268
zed	process_peaks_footprint_mib	304	272 428 285 573 304
zed	process_peaks_rss_mib	476	418 728 451 907 476
zed	footprint_mib	173	180 149 177 171 173
zed	rss_mib	226	230 226 228 220 213
zed	pressure_level	1	1 1 1 1 1
zed	compressor_mib	5321	5888 5167 4466 5538 5321
zed	swap_mib	891	939 931 891 883 883
zed	load	47.2	19.4 63.2 71.8 43.5 47.2
winc	window_s	1.23	1.60 1.23 1.37 0.63 0.84
winc	ready_s	1.94	2.24 1.94 1.99 1.22 1.44
winc	cpu_s	1.02	1.06 1.02 0.83 0.87 1.06
winc	idle_pct	0.1	0.6 0.0 0.0 0.2 0.1
winc	exthost_mib	0	0 0 0 0 0
winc	quit_s	0.21	0.19 0.07 0.21 0.24 0.22
winc	peak_footprint_mib	72	74 71 71 86 72
winc	peak_rss_mib	158	158 158 157 157 158
winc	process_peaks_footprint_mib	86	91 82 86 88 85
winc	process_peaks_rss_mib	159	159 159 158 159 160
winc	footprint_mib	53	74 53 53 52 56
winc	rss_mib	153	158 153 106 157 96
winc	pressure_level	1	1 1 1 1 1
winc	compressor_mib	4766	5570 4296 4457 4766 8781
winc	swap_mib	883	939 891 883 883 883
winc	load	38.5	15.1 55.2 57.9 23.1 38.5
wu	window_s	1.73	1.73 1.12 1.86 0.99 3.07
wu	ready_s	8.86	8.86 4.61 23.50 2.67 18.08
wu	cpu_s	3.84	3.84 3.56 5.20 3.02 5.04
wu	idle_pct	0.1	0.1 0.1 0.1 0.3 0.1
wu	exthost_mib	0	0 0 0 0 0
wu	quit_s	0.18	0.21 0.18 0.15 0.17 0.22
wu	peak_footprint_mib	225	244 231 221 225 222
wu	peak_rss_mib	250	244 260 250 262 247
wu	process_peaks_footprint_mib	1768	1768 405 2645 671 2671
wu	process_peaks_rss_mib	2808	2808 602 4194 1179 4162
wu	footprint_mib	171	171 170 168 173 173
wu	rss_mib	182	165 187 161 194 182
wu	pressure_level	1	1 1 1 1 1
wu	compressor_mib	4729	4697 4223 6578 4729 8420
wu	swap_mib	883	931 891 883 883 883
wu	load	57.3	43.0 57.3 57.9 13.3 84.1
```

## Linux, a large folder: RSCode 1.151.0.5 and VS Code 1.151.0

The first Linux run (rscode#1638), on December 23, 2026: median of five measured runs per app after one warm-up, in rotation, with the command of `docs/performance.md`, "Run it on Linux". RSCode is the 1.151.0.5 release archive for Linux arm64 (`fe776d60824`), VS Code the official 1.151.0 archive (`b0a88f1ae0e`). Both opened a tree of 84,201 folders and 800,000 files made by `port/tools/perf/large-tree`, with AI features disabled, in the Linux arm64 build container (kernel 6.18, 4 cores, 12 GiB, Xvfb, no GPU). The container's machine was shared and under load: one-minute load in its virtual machine from 11.4 to 42.8, on the host from 11 to 74 with a median of 27.

- The method is the one before the paired rounds of rscode#1661: five rounds in a fixed rotation at any load, `ready_s` from CPU samples 0.5 s apart, and `cpu_s` without the processes that had exited. Five rounds give no 95% interval, so `port/tools/perf/bench-check.ts` can call no metric of this table ahead or behind.
- The limit, `fs.inotify.max_user_watches`, was 97,261. The container cannot raise it: `/proc/sys` is mounted read-only, `sysctl -w` is refused and so is `unshare -r`. So this is not the tree of rscode#848 (225,157 folders, 2.2 million files) and the limit is not above twice the folders.
- Only the first round compares the whole job: both apps held a watch on every folder at 90 s. In rounds 2 to 5 neither did (`watches`), so CPU, idle CPU and memory of those rounds leave out a part of the walk that is not the same for the two apps. In a check after the run, on a new tree, RSCode held 3,900 watches at 90 s and 14,190 at 180 s, still rising far below the limit, while tasks waited for the virtual machine's disk 57 to 80% of the time: the disk was the brake, not the limit. VS Code held 24 at 105 s, where the check ended.
- The times say how large a wait is, not which app is ahead: `extension_s` of one app differs by more than 4 times between rounds.

```tsv
app	metric	median	samples
rscode	extension_s	5.39	8.08 14.08 3.83 3.35 5.39 
rscode	window_s	1.09	2.15 0.83 1.09 2.32 0.97 
rscode	ready_s	8.41	12.84 8.41 6.29 4.65 16.30 
rscode	cpu_s	3.50	5.02 3.50 2.05 2.29 4.65 
rscode	idle_pct	3.9	3.5 8.2 3.9 2.7 11.3 
rscode	exthost_mib	100	105 100 100 100 100 
rscode	quit_s	3.51	14.62 5.39 1.87 3.51 1.23 
rscode	peak_anonymous_mib	203	408 203 192 196 205 
rscode	peak_rss_mib	421	789 421 415 421 423 
rscode	process_peaks_rss_mib	442	1129 442 428 429 447 
rscode	pss_mib	392	421 392 382 376 405 
rscode	anonymous_mib	202	231 202 192 193 205 
rscode	rss_mib	416	446 416 406 408 420 
rscode	swap_mib	49	7 15 52 50 49 
rscode	load	17.3	20.9 17.3 16.1 34.7 11.4 
rscode	watches	37300	84217 37300 17720 25830 45940 
rscode	max_user_watches	97261	97261 97261 97261 97261 97261 
vscode	extension_s	8.88	20.38 8.88 4.94 6.74 20.28 
vscode	window_s	1.52	2.51 0.96 0.98 1.52 2.70 
vscode	ready_s	22.44	25.56 22.44 17.45 13.37 45.55 
vscode	cpu_s	18.59	31.95 18.59 14.32 11.46 19.02 
vscode	idle_pct	2.1	0.5 0.5 2.6 2.1 17.3 
vscode	exthost_mib	74	75 74 74 76 73 
vscode	quit_s	2.82	10.99 1.77 3.40 1.25 2.82 
vscode	peak_anonymous_mib	941	990 958 941 803 889 
vscode	peak_rss_mib	1920	1959 1937 1920 1733 1865 
vscode	process_peaks_rss_mib	2102	2281 2012 2102 2050 2130 
vscode	pss_mib	759	962 757 754 759 782 
vscode	anonymous_mib	498	701 496 493 498 526 
vscode	rss_mib	1465	1669 1465 1461 1462 1489 
vscode	swap_mib	49	7 34 51 49 404 
vscode	load	19.9	24.1 19.9 42.8 16.8 16.1 
vscode	watches	23	84236 24 23 23 23 
vscode	max_user_watches	97261	97261 97261 97261 97261 97261 
```

## RSCode 1.151.0.4

Median of five measured runs per editor after one warm-up, on December 18, 2026, using an Apple M1 Max Mac Studio with 32 GiB of RAM and macOS 27.3. The packaged arm64 build from `6d6457b7c92`, VS Code 1.151.0 and Zed 1.33.0 opened the VS Code 1.151.0 checkout in rotation with separate profiles, AI features disabled and a warm file cache. `port/tools/perf/bench` measured each process tree for 90 seconds. One-minute load ranged from 1.9 to 3.5. Peak memory pressure level was 1.

```tsv
app	metric	median	samples
rscode	window_s	0.65	1.23 0.58 0.65 0.65 0.58
rscode	ready_s	1.79	2.38 1.16 1.79 1.81 1.73
rscode	cpu_s	1.41	1.40 1.41 1.41 1.43 1.38
rscode	idle_pct	0.7	0.7 0.7 0.7 0.7 0.7
rscode	exthost_mib	81	81 82 80 80 82
rscode	quit_s	0.12	0.13 0.12 0.12 0.12 0.13
rscode	peak_footprint_mib	264	262 263 264 265 265
rscode	peak_rss_mib	367	367 366 366 370 370
rscode	process_peaks_footprint_mib	407	406 408 399 436 407
rscode	process_peaks_rss_mib	741	739 744 728 755 741
rscode	footprint_mib	234	232 234 231 237 238
rscode	rss_mib	353	351 353 349 354 353
rscode	pressure_level	1	1 1 1 1 1
rscode	compressor_mib	2633	2649 2645 2633 2630 2628
rscode	swap_mib	468	468 468 468 468 468
rscode	load	2.6	2.6 2.5 2.7 2.9 1.9
vscode	window_s	0.87	0.88 0.85 0.77 0.87 0.91
vscode	ready_s	11.99	12.01 11.99 11.92 11.99 12.03
vscode	cpu_s	9.21	9.21 9.07 9.26 9.20 9.26
vscode	idle_pct	0.9	0.9 0.9 0.9 0.8 0.9
vscode	exthost_mib	107	107 107 106 108 108
vscode	quit_s	0.69	0.47 0.97 0.95 0.69 0.47
vscode	peak_footprint_mib	1221	1211 1221 1255 1268 1213
vscode	peak_rss_mib	1997	1965 1988 1997 2039 2025
vscode	process_peaks_footprint_mib	1611	1590 1602 1634 1642 1611
vscode	process_peaks_rss_mib	2546	2516 2540 2546 2567 2552
vscode	footprint_mib	741	740 742 741 742 738
vscode	rss_mib	1674	1631 1673 1679 1674 1683
vscode	pressure_level	1	1 1 1 1 1
vscode	compressor_mib	2632	2648 2639 2632 2630 2582
vscode	swap_mib	468	468 468 468 468 468
vscode	load	2.3	2.2 2.2 2.3 3.1 3.5
zed	window_s	0.61	0.59 0.62 0.52 0.61 0.62
zed	ready_s	2.36	2.34 2.38 2.29 2.36 2.38
zed	cpu_s	1.98	1.96 2.04 1.97 1.98 2.09
zed	idle_pct	0.6	0.6 0.6 0.6 0.6 0.6
zed	exthost_mib	0	0 0 0 0 0
zed	quit_s	0.29	0.29 0.39 0.28 0.37 0.27
zed	peak_footprint_mib	191	183 189 191 195 209
zed	peak_rss_mib	275	275 272 276 275 281
zed	process_peaks_footprint_mib	274	259 275 258 285 274
zed	process_peaks_rss_mib	464	467 431 464 467 439
zed	footprint_mib	176	151 179 150 177 176
zed	rss_mib	228	228 230 228 229 228
zed	pressure_level	1	1 1 1 1 1
zed	compressor_mib	2631	2646 2634 2631 2629 2582
zed	swap_mib	468	468 468 468 468 468
zed	load	2.6	2.3 2.9 2.5 2.6 3.1
```

## RSCode 1.151.0.3

Median of five runs after one warm-up per editor on an Apple M1 Max running macOS 27.3, December 17, 2026 (CET). Build `82da3a60087` opened the VS Code 1.151.0 checkout with a warm file cache. The editors ran in rotation with separate profiles and AI features disabled. One-minute load ranged from 1.4 to 3.7. Maximum memory pressure level was 1. Run with `port/tools/bench` at the release tag.

```tsv
app	metric	median	samples
rscode	window_s	0.55	0.55 0.55 0.56 0.55 0.55
rscode	ready_s	1.14	1.12 1.12 1.73 1.14 1.14
rscode	cpu_s	1.17	1.09 1.19 1.06 1.17 1.20
rscode	idle_pct	0.3	0.3 0.3 0.3 0.3 0.3
rscode	exthost_mib	79	79 79 78 78 79
rscode	quit_s	0.13	0.13 0.13 0.12 0.12 0.13
rscode	peak_footprint_mib	215	215 213 215 216 216
rscode	peak_rss_mib	331	331 333 329 331 331
rscode	process_peaks_footprint_mib	339	344 337 339 341 335
rscode	process_peaks_rss_mib	606	616 600 606 608 590
rscode	footprint_mib	187	187 187 186 186 188
rscode	rss_mib	315	315 315 314 314 315
rscode	pressure_level	1	1 1 1 1 1
rscode	compressor_mib	2140	2145 2145 2140 2140 2140
rscode	swap_mib	1562	1570 1570 1562 1562 1562
rscode	load	1.8	1.8 2.9 1.8 1.5 2.6
vscode	window_s	0.73	0.73 0.73 0.72 0.75 0.72
vscode	ready_s	11.98	11.98 11.98 11.94 12.03 11.93
vscode	cpu_s	8.82	8.74 8.83 8.82 9.04 8.75
vscode	idle_pct	0.9	1.0 0.9 0.9 0.9 0.9
vscode	exthost_mib	105	104 105 105 105 104
vscode	quit_s	0.93	0.41 0.94 0.93 0.97 0.72
vscode	peak_footprint_mib	1190	1175 1212 1190 1176 1229
vscode	peak_rss_mib	1933	1930 1962 1929 1933 1937
vscode	process_peaks_footprint_mib	1560	1558 1605 1570 1552 1560
vscode	process_peaks_rss_mib	2403	2417 2441 2403 2399 2370
vscode	footprint_mib	706	707 705 706 707 705
vscode	rss_mib	1600	1592 1628 1603 1587 1600
vscode	pressure_level	1	1 1 1 1 1
vscode	compressor_mib	2140	2145 2145 2140 2140 2140
vscode	swap_mib	1562	1570 1570 1562 1562 1562
vscode	load	1.8	1.8 2.3 1.8 1.4 2.2
zed	window_s	0.51	0.51 0.50 0.52 0.49 0.51
zed	ready_s	0.53	0.53 0.53 1.14 0.52 0.53
zed	cpu_s	1.59	1.59 1.59 1.68 1.59 1.60
zed	idle_pct	0.6	0.6 0.6 0.6 0.6 0.6
zed	exthost_mib	0	0 0 0 0 0
zed	quit_s	0.35	0.35 0.35 0.36 0.36 0.27
zed	peak_footprint_mib	181	182 179 184 181 179
zed	peak_rss_mib	264	264 262 266 270 262
zed	process_peaks_footprint_mib	234	234 235 243 225 225
zed	process_peaks_rss_mib	387	387 387 393 356 353
zed	footprint_mib	145	144 145 146 145 145
zed	rss_mib	219	218 219 220 219 219
zed	pressure_level	1	1 1 1 1 1
zed	compressor_mib	2140	2145 2141 2140 2140 2140
zed	swap_mib	1562	1570 1570 1562 1562 1562
zed	load	1.8	3.7 2.3 1.8 1.7 1.8
```

## Earlier measurements

RSCode against VS Code 1.150.0 and Zed 1.32.0, all packaged release builds, opening the VS Code 1.150.0 checkout (22408 files by `fd -H -t f`, a git repository with its `node_modules`), measured from outside with `port/tools/perf/bench`. Median of 5 runs after one warm-up run per app, runs alternating between the apps, on 2026-12-14. Two RSCode builds ran in the same rounds: commit 434858bad42 (PR #511, gpui-fast c606fa6 and the latest crates) and the latest release, 1.150.0.1. VS Code and Zed are the same samples in both tables.

RSCode at commit 434858bad42:

| | RSCode 434858bad42 | VS Code 1.150.0 | Zed 1.32.0 |
|---|---|---|---|
| Window with the folder | 0.57 s | 0.72 s | 0.66 s |
| Ready (CPU settled) | 2.27 s | 12.23 s | 2.39 s |
| CPU time until ready | 1.34 s | 9.17 s | 1.87 s |
| Peak memory (footprint, all processes) | 223 MiB | 1203 MiB | 162 MiB |
| Peak memory (RSS, all processes) | 343 MiB | 2024 MiB | 276 MiB |
| Memory at 90 s (footprint, all processes) | 200 MiB | 716 MiB | 146 MiB |
| of which the extension host | 76 MiB | 111 MiB | - |
| Memory at 90 s (RSS, all processes) | 329 MiB | 1690 MiB | 224 MiB |
| Sum of each process's peak footprint | 369 MiB | 1580 MiB | 255 MiB |
| Sum of each process's peak RSS | 719 MiB | 2570 MiB | 498 MiB |
| Idle CPU, 60 to 90 s after launch | 0.7 % of a core | 0.6 % of a core | 0.7 % of a core |
| Quit | 0.14 s | 1.20 s | 0.28 s |

RSCode 1.150.0.1, the latest release:

| | RSCode 1.150.0.1 | VS Code 1.150.0 | Zed 1.32.0 |
|---|---|---|---|
| Window with the folder | 0.56 s | 0.72 s | 0.66 s |
| Ready (CPU settled) | 2.28 s | 12.23 s | 2.39 s |
| CPU time until ready | 1.30 s | 9.17 s | 1.87 s |
| Peak memory (footprint, all processes) | 232 MiB | 1203 MiB | 162 MiB |
| Peak memory (RSS, all processes) | 342 MiB | 2024 MiB | 276 MiB |
| Memory at 90 s (footprint, all processes) | 208 MiB | 716 MiB | 146 MiB |
| of which the extension host | 74 MiB | 111 MiB | - |
| Memory at 90 s (RSS, all processes) | 329 MiB | 1690 MiB | 224 MiB |
| Sum of each process's peak footprint | 369 MiB | 1580 MiB | 255 MiB |
| Sum of each process's peak RSS | 718 MiB | 2570 MiB | 498 MiB |
| Idle CPU, 60 to 90 s after launch | 0.4 % of a core | 0.6 % of a core | 0.7 % of a core |
| Quit | 0.13 s | 1.20 s | 0.28 s |

Setup:

- Machine: Mac Studio, Apple M1 Max (10 cores), 32 GB, macOS 27.2.1. The Studio ran no other build during the run: the highest 1-minute load average of each run was 2.9 to 8.3. Memory pressure was normal (level 1) in every run, the compressor held 3.0 to 3.4 GiB and swap was 0.
- RSCode 434858bad42: the GitHub release 1.150.0.1 app (`RSCode-1.150.0.1-darwin-arm64.zip`) with its binary and `out-exthost/bootstrap-exthost.js` replaced by the commit's release build (`cargo gc build --release -p app`) and `port/tools/build/build-exthost` bundle, signed again ad hoc. A `port/tools/macos/package-app` on the Studio has no `node_modules`, so its git extension does not activate (`port/notes.md`, "Zed gate, peak memory").
- RSCode 1.150.0.1: the GitHub release app as downloaded.
- VS Code: the official 1.150.0 darwin-arm64 build in `/Applications/Visual Studio Code.app`, started with `--disable-extension GitHub.copilot-chat`: the port leaves Copilot Chat out by decision (`port/notes.md`), so both run the same built-in extensions.
- Zed: the official 1.32.0 darwin-aarch64 build in `/Applications/Zed.app`, started by `port/tools/perf/bench-zed`: AI features, updates and telemetry off.
- All: default settings except `"chat.disableAIFeatures": true` (without it VS Code opens its Copilot sign-in dialog on every start of a fresh profile and keeps a core busy drawing it), `--disable-workspace-trust` for RSCode and VS Code (otherwise both open the folder in Restricted Mode, without git and most extensions), an empty extensions folder, and one user data folder per app for all its runs, so caches are warm after the warm-up.

Method (`port/tools/perf/bench`, header): window is launch to the first on-screen window of the launched process; ready is launch to the start of the first 2 s after the window in which the process tree used under 10% of a core in each 0.5 s; CPU time is the tree's at ready, without processes that exited before; idle CPU is the tree's from 60 s to 90 s after launch; quit is the quit Apple event until every process of the tree is gone.

Memory, plainly:

- Peak or snapshot: both. `port/tools/perf/bench-memory.swift` reads every process of the tree with `proc_pid_rusage` (`RUSAGE_INFO_V4`) from launch to the end of the idle window, 90 s after launch: every 250 ms, and at once when a process of the tree forks or exits. Peak memory is the largest tree sum of one such scan, a sum at one instant. Memory at 90 s is the last scan, the settled snapshot. The sums of each process's peak add every process's own maximum, whenever it happened, so they are higher than any instant: the kernel's lifetime peak footprint (`ri_lifetime_max_phys_footprint`) per process, and the largest RSS seen per process (the kernel keeps no RSS peak).
- Footprint or RSS: both. Footprint (`ri_phys_footprint`) is what Activity Monitor calls Memory and `footprint(1)` prints: the process's own dirty, compressed and GPU memory. RSS (`ri_resident_size`) is Activity Monitor's Real Memory: resident pages, with shared pages (frameworks, Electron's mapped files) counted again in every process that maps them, so the RSS sums overstate the memory a tree takes.
- Subprocesses: included. The tree is the launched process and every descendant, git, ripgrep, tsserver and the extension host among them; a process stays counted after its parent exits, and a child that exits between two scans is read once more as a zombie when it exits, so its kernel peak counts.
- Cache: warm. Each app's user data folder keeps its caches across runs, after one warm-up run, and the file cache is not emptied. `COLD=1` runs `sudo -n purge` before every run for cold starts; that needs passwordless sudo for `purge`, which the Studio does not have, so no cold numbers here.
- Compression: footprint counts a process's compressed pages at their uncompressed size, RSS does not count them. Per run the bench records the machine's memory pressure level, compressor size, swap used and 1-minute load average (the highest of each over the run), in the samples below.

Read with care:

- Ready is bimodal in both RSCode builds, about 1.1 s or 2.8 s (434858bad42: 1.09 to 2.87, 1.150.0.1: 1.13 to 2.82), so its median moves with how many runs land on the slow side; not traced. CPU time until ready does not move with it (1.32 to 1.37 s, 1.24 to 1.41 s).
- Zed is ahead of RSCode on every memory row in this run: `bun port/tools/perf/bench-check.ts run.tsv <rscode app> zed` fails the 6 memory metrics for both RSCode builds, while every metric is within `port/budgets.json`. The 2026-12-11 run opened the 1.148.0 checkout on a loaded machine (load 9 to 24), where Zed measured 326 MiB peak footprint; this one is not comparable to it.
- 434858bad42 against 1.150.0.1: within the samples' spread on every row; peak footprint 223 against 232 MiB, idle CPU 0.7 against 0.4 %.

Samples (s, %, MiB), in run order:

| metric | RSCode 434858bad42 | RSCode 1.150.0.1 | VS Code 1.150.0 | Zed 1.32.0 |
|---|---|---|---|---|
| window | 0.57 0.51 0.56 0.64 0.57 | 0.56 0.43 0.54 0.61 0.62 | 0.74 0.51 0.72 2.26 0.69 | 0.63 0.69 0.89 0.63 0.66 |
| ready | 2.27 1.09 2.87 1.79 2.29 | 1.13 2.78 2.82 2.28 1.23 | 12.35 11.56 12.23 13.48 11.89 | 2.39 2.41 2.12 2.39 2.41 |
| CPU until ready | 1.34 1.32 1.36 1.37 1.32 | 1.30 1.24 1.37 1.41 1.27 | 9.17 8.96 9.27 9.42 9.12 | 1.87 1.84 2.10 1.88 1.83 |
| idle CPU | 0.7 0.9 0.8 0.3 0.6 | 0.4 0.4 0.3 0.7 0.6 | 0.6 0.7 0.2 0.6 0.8 | 0.4 0.7 0.4 0.7 0.8 |
| peak footprint | 222 226 222 224 223 | 234 226 235 232 224 | 1237 1203 1171 1147 1283 | 161 162 162 165 160 |
| peak RSS | 340 348 343 342 345 | 345 342 343 339 341 | 2070 2024 2014 1981 2055 | 275 277 266 280 276 |
| footprint at 90 s | 200 209 197 210 200 | 208 212 200 205 210 | 720 715 713 716 721 | 146 147 129 147 145 |
| extension host | 76 76 74 75 76 | 74 78 76 73 74 | 111 112 111 111 111 | - |
| RSS at 90 s | 329 331 330 329 329 | 329 329 331 327 326 | 1686 1604 1695 1690 1727 | 224 194 225 225 223 |
| sum of process peak footprints | 364 374 370 369 364 | 374 369 363 368 369 | 1598 1572 1579 1580 1614 | 257 251 298 253 255 |
| sum of process peak RSS | 719 724 733 703 715 | 724 724 718 703 706 | 2603 2570 2560 2551 2608 | 502 478 595 491 498 |
| quit | 0.13 0.14 0.14 0.14 0.14 | 0.14 0.07 0.13 0.14 0.12 | 1.20 0.46 1.28 1.23 0.46 | 0.27 0.34 0.29 0.28 0.28 |
| memory pressure level | 1 1 1 1 1 | 1 1 1 1 1 | 1 1 1 1 1 | 1 1 1 1 1 |
| compressor | 3228 3028 3135 3078 3056 | 3202 2965 3118 3075 3376 | 3087 3082 3053 3071 3358 | 3073 3148 3099 3065 3314 |
| swap used | 0 0 0 0 0 | 0 0 0 0 0 | 0 0 0 0 0 | 0 0 0 0 0 |
| 1-minute load | 4.6 4.7 4.0 5.8 3.7 | 4.8 2.9 4.2 5.5 8.3 | 3.8 3.8 4.0 5.9 5.6 | 3.3 5.0 5.3 5.9 3.9 |

To rerun, on the Studio, with the release app unpacked in `/tmp/bench-rel` and a copy in `/tmp/bench-branch` whose binary and `out-exthost/bootstrap-exthost.js` are the commit's (add `COLD=1` for cold starts):

```
FOLDER=$HOME/Developer/vscode-ref-1.150.0 SETTINGS='{"chat.disableAIFeatures": true}' \
APPS="rscode-branch=/tmp/bench-branch/RSCode.app/Contents/MacOS/rscode;rscode-1.150.0.1=/tmp/bench-rel/RSCode.app/Contents/MacOS/rscode;vscode=\"/Applications/Visual Studio Code.app/Contents/MacOS/Code\" --disable-extension GitHub.copilot-chat;zed=port/tools/perf/bench-zed \"\$BENCH_DATA\" \"\$FOLDER\"" \
port/tools/perf/bench > run.tsv
```

The 2026-12-11 run (rscode/main 21ee1804455 against VS Code 1.150.0 and Zed 1.32.0 on the 1.148.0 checkout), the run against VS Code 1.148.0 with 7f83fce8753 (peak footprint 488 MiB), the earlier memory-only numbers (milestones 1 and 2: an idle empty window, a dev build of the reference) and the snapshot-only numbers before peaks were measured are in this file's git history.
