// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Speed and disk of copies from the store against `git worktree add` (ORG-192, `treeBench.test.ts`). To run it:
//! `KNOX_TREE_BENCH=<scratch folder> cargo test --release -p knox_org --lib -- --ignored --nocapture tree_bench`

use super::*;
use knox_tools::testing::git_in;
use std::time::Instant;

/// 15 files to a folder, about the shape of the kernel.
fn synthetic(root: &Path, count: usize, average: usize) {
    let line = "static int knox_fn(struct dev *d, u32 reg) { return readl(d->base + reg); }\n";
    for n in 0..count {
        let folder = root.join(format!("d{}/s{}", n / 15 % 40, n / 15));
        let size = average / 2 + (n as u32).wrapping_mul(2_654_435_761) as usize % average;
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(format!("f{n}.c")), format!("// {n}\n{}", line.repeat(size.div_ceil(line.len())))).unwrap();
    }
}

fn ms<T>(work: impl FnOnce() -> T) -> (T, u128) {
    let start = Instant::now();
    let done = work();
    (done, start.elapsed().as_millis())
}

fn median(mut times: Vec<u128>) -> u128 {
    times.sort_unstable();
    times[times.len() / 2]
}

#[test]
#[ignore = "a measurement, which needs minutes and KNOX_TREE_BENCH"]
fn tree_bench() {
    let scratch = PathBuf::from(std::env::var_os("KNOX_TREE_BENCH").unwrap());
    for (name, count, average, runs) in [("small", 200, 4_000, 7), ("large", 10_000, 8_000, 5), ("kernel", 85_000, 14_000, 3)] {
        let dir = scratch.join(name);
        let root = dir.join("repo");
        synthetic(&root, count, average);
        for args in [&["init", "-q"][..], &["add", "-A"], &["-c", "user.name=t", "-c", "user.email=t@localhost", "commit", "-q", "-m", "init"]] {
            git_in(&root, args);
        }
        let store = TreeStore::new(dir.join("store"), None);
        let freeze = || store.work_now(None, |trees| trees.freeze(&root, &[])).unwrap();
        let (_, first) = ms(freeze);
        std::thread::sleep(Duration::from_millis(2_500));
        freeze();
        let mut times = [const { Vec::new() }; 4];
        for n in 0..runs {
            let (worktree, copy) = (dir.join(format!("g{n}")), dir.join(format!("c{n}")));
            times[0].push(ms(|| git_in(&root, &["worktree", "add", "-q", "--detach", worktree.to_str().unwrap()])).1);
            let (base, time) = ms(freeze);
            times[1].push(time);
            times[2].push(ms(|| store.work_now(None, |trees| trees.checkout(&base, &copy, &root, None)).unwrap()).1);
            fs::write(copy.join("new.txt"), "x").unwrap();
            let (changes, time) = ms(|| store.work_now(None, |trees| trees.changes(&base, &copy, &[], None)).unwrap());
            assert_eq!(changes.len(), 1);
            times[3].push(time);
            git_in(&root, &["worktree", "remove", "--force", worktree.to_str().unwrap()]);
            fs::remove_dir_all(copy).unwrap();
        }
        let [git, freeze, checkout, capture] = times.map(median);
        println!("{name}: first freeze {first} ms, git worktree add {git} ms, freeze {freeze} ms, checkout {checkout} ms, capture {capture} ms");
        fs::remove_dir_all(dir).unwrap();
    }
}
