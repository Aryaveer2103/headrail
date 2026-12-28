//! Times the engine on one repo. Used by `scripts/bench.py`, which makes repos
//! for it. Prints lines like `name<TAB>milliseconds`, each the median of a few.

use headrail_core::diff::HUGE;
use headrail_core::snapshot::{IdCache, PointKind};
use headrail_core::{Cancel, Repo, Result};
use std::path::Path;
use std::time::Instant;

fn time<T>(name: &str, times: usize, mut f: impl FnMut() -> Result<T>) -> Result<T> {
    let mut all = Vec::new();
    let mut last = None;
    for _ in 0..times {
        let t = Instant::now();
        last = Some(f()?);
        all.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    all.sort_by(f64::total_cmp);
    println!("{name}\t{:.1}", all[all.len() / 2]);
    Ok(last.expect("at least one run"))
}

fn main() -> Result<()> {
    let path = std::env::args_os().nth(1).expect("usage: bench <repo>");
    let r = Repo::open_ready(Path::new(&path))?;
    let c = Cancel::new();
    let s = time("status", 9, || r.status(&c))?;
    time("history: first page of 300", 5, || r.log("HEAD", 0, 300, &c))?;
    time("history: page at commit 40000", 3, || r.log("HEAD", 40_000, 300, &c))?;
    time("history: search everything", 3, || {
        r.search_log(headrail_core::history::Start::One("HEAD"), "no such words here", &Default::default(), 500, &c)
    })?;
    let tips = time("graph: all branches and tags", 5, || r.tips())?;
    time("graph: first page of 300", 5, || r.log_all(&tips, 0, 300, &c))?;
    time("graph: page at commit 40000", 3, || r.log_all(&tips, 40_000, 300, &c))?;
    if let Some(f) = s.files.iter().find(|f| f.path.to_string() == "big.txt") {
        time("diff of 10000 lines", 5, || r.diff_file(f, HUGE, &c))?;
    }
    let first = IdCache::default();
    let p = time("checkpoint, first one", 1, || r.save_point(PointKind::Checkpoint, "bench", &first, &c))?;
    time("checkpoint, later ones", 5, || r.save_point(PointKind::Checkpoint, "bench", &first, &c))?;
    time("what changed since a checkpoint", 5, || r.changed_since(&p, &first, &c))?;
    Ok(())
}
