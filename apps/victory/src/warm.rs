//! `victory warm`: host pipelines made ahead of a run (`known_pipelines`), in
//! processes of their own: a compiler that crashes or hangs costs one pipeline.

use std::collections::HashSet;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use victory_hle::known_pipelines as known;

/// Pipelines a process makes before another takes its place: the compiler's
/// and the translations' memory goes with it.
const AT_ONCE: usize = 40;
/// A pipeline that takes longer is taken for one the compiler hangs on.
const LONGEST: Duration = Duration::from_secs(180);

/// As the runs count one that takes long.
const SLOW_MS: f64 = 1000.0;

const WARM_DONE: &str = "warm-done.txt";
const WARM_BAD: &str = "warm-bad.txt";
const EARLY: &str = "early-pipelines.txt";
const SLOW: &str = "slow-pipelines.txt";
const LIBRARY_DONE: &str = "library-done.txt";
const SHADER_BOOK: &str = "known-shaders.bin";
const PIPELINE_BOOK: &str = "known-pipelines.bin";

fn folder() -> Result<PathBuf> {
    let cfg = victory_core::Config::load()?;
    Ok(cfg.cache_subdir("shaders")?.with_file_name("pipelines"))
}

/// The driver keeps made pipelines by the program that made them. This is the
/// same identity `run` writes into `warm-done.txt`; a cache made by another
/// build or driver is not counted.
pub(crate) fn fingerprint() -> String {
    let program = std::env::current_exe().map(|p| p.to_string_lossy().to_lowercase()).unwrap_or_default();
    let mut h = blake3::Hasher::new();
    h.update(known::fingerprint().as_bytes());
    h.update(program.as_bytes());
    h.finalize().to_hex()[..16].to_owned()
}

/// The state of the caches a run depends on. A marker written after preload
/// must describe these counts, and a later start must accept it only if the
/// files still hold them: exit status alone says nothing about completeness.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CacheState {
    pub(crate) fingerprint: String,
    pub(crate) warm_ready: usize,
    pub(crate) warm_required: usize,
    pub(crate) library_ready: usize,
    pub(crate) library_required: usize,
    pub(crate) books: bool,
    pub(crate) library_blob: bool,
}

impl CacheState {
    pub(crate) fn complete(&self) -> bool {
        self.books
            && self.warm_required > 0
            && self.warm_ready == self.warm_required
            && self.library_ready == self.library_required
            && (self.library_required == 0 || self.library_blob)
    }

    pub(crate) fn text(&self) -> String {
        format!(
            "fingerprint={}\nwarm={}/{}\nlibrary={}/{}\nbooks={}\nlibrary_blob={}\n",
            self.fingerprint,
            self.warm_ready,
            self.warm_required,
            self.library_ready,
            self.library_required,
            u8::from(self.books),
            u8::from(self.library_blob)
        )
    }

    pub(crate) fn describe(&self) -> String {
        format!(
            "warm {} of {}, library {} of {}, books {}, library blob {}",
            self.warm_ready,
            self.warm_required,
            self.library_ready,
            self.library_required,
            self.books,
            self.library_blob
        )
    }
}

fn lines(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path).unwrap_or_default().lines().map(str::to_owned).collect()
}

fn first_field(line: &str) -> Option<&str> {
    line.split_whitespace().next().filter(|s| !s.is_empty())
}

/// A set of pipeline keys from a list that may also hold a count or a reason.
fn key_set(path: &Path) -> HashSet<String> {
    lines(path).iter().filter_map(|l| first_field(l).map(str::to_owned)).collect()
}

/// Only lines that say the pipeline was really made count. The older two-field
/// lines meant "attempted", which is not what a readiness marker may claim.
fn done_set(path: &Path, fingerprint: &str) -> HashSet<String> {
    lines(path)
        .iter()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            if words.next()? != fingerprint {
                return None;
            }
            let key = words.next()?;
            (words.next()? == "1").then(|| key.to_owned())
        })
        .collect()
}

fn library_done_set(path: &Path, fingerprint: &str) -> HashSet<String> {
    lines(path)
        .iter()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            if words.next()? != fingerprint {
                return None;
            }
            Some(words.next()?.to_owned())
        })
        .collect()
}

fn state_in(dir: &Path, fingerprint: &str) -> CacheState {
    let keys = known::keys(dir);
    let bad = key_set(&dir.join(WARM_BAD));
    let early = key_set(&dir.join(EARLY));
    let slow = key_set(&dir.join(SLOW));
    let warm = done_set(&dir.join(WARM_DONE), fingerprint);
    let library = library_done_set(&dir.join(LIBRARY_DONE), fingerprint);
    let eligible = |key: &String| !bad.contains(key);
    let warm_required = keys.iter().filter(|key| eligible(key)).count();
    let warm_ready = keys.iter().filter(|key| eligible(key) && warm.contains(*key)).count();
    let library_required = keys.iter().filter(|key| eligible(key) && (early.contains(*key) || slow.contains(*key))).count();
    let library_ready = keys.iter().filter(|key| eligible(key) && (early.contains(*key) || slow.contains(*key)) && library.contains(*key)).count();
    let books = dir.join(PIPELINE_BOOK).is_file()
        && std::fs::metadata(dir.join(SHADER_BOOK)).is_ok_and(|m| m.len() > 0);
    // Where no pipeline needs storing there is nothing to open. Otherwise a
    // present file is not enough: the driver may reject it and start empty.
    let library_blob = library_required == 0 || known::library_blob_ok(dir);
    CacheState {
        fingerprint: fingerprint.to_owned(),
        warm_ready,
        warm_required,
        library_ready,
        library_required,
        books,
        library_blob,
    }
}

/// What the caches say right now, for the launcher's marker and its reports.
pub(crate) fn cache_state() -> Result<CacheState> {
    Ok(state_in(&folder()?, &fingerprint()))
}

pub fn run(jobs: Option<usize>, limit: Option<usize>, again: bool, used: bool, these: Option<String>) -> Result<()> {
    let dir = folder()?;
    if let Some(these) = these {
        return make(&dir, &these);
    }
    let began = Instant::now();
    // (A first preload on a PC no run has written pipelines down on yet: none known.)
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    victory_hle::known_pipelines::use_translations(dir.with_file_name("shaders"));
    // The driver keeps what is made here by program path: made by another copy of
    // this program, a pipeline is not made for this one.
    let fingerprint = fingerprint();
    let done_file = dir.join(WARM_DONE);
    let bad_file = dir.join(WARM_BAD);
    let keys = known::keys(&dir);
    let done = done_set(&done_file, &fingerprint);
    let bad = key_set(&bad_file);
    let early = key_set(&dir.join(EARLY));
    // Those earlier runs drew with first, the others in no order (by key).
    let mut all: Vec<usize> = (0..keys.len())
        .filter(|&n| {
            let key = keys[n].as_str();
            (again || !done.contains(key)) && !bad.contains(key) && (!used || early.contains(key))
        })
        .collect();
    all.sort_by_key(|&n| (!early.contains(keys[n].as_str()), &keys[n]));
    all.truncate(limit.unwrap_or(usize::MAX));
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    let jobs = jobs.unwrap_or(cores * 2 / 3).max(1);
    println!(
        "{} pipelines known, {} made before ({fingerprint}), {} bad; {} to make, {jobs} processes",
        keys.len(),
        done.len(),
        bad.len(),
        all.len()
    );
    let chunks: Vec<&[usize]> = all.chunks(AT_ONCE).collect();
    let next = AtomicUsize::new(0);
    let state = Mutex::new((Vec::<f64>::new(), 0usize, 0usize));
    let done_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(&done_file)?);
    // (Read back by the runs: these are made beside the others, not before.)
    let slow_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(dir.join(SLOW))?);
    let bad_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(&bad_file)?);
    std::thread::scope(|s| {
        for _ in 0..jobs.min(chunks.len()) {
            s.spawn(|| {
                while let Some(&chunk) = chunks.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let mut rest = chunk;
                    while !rest.is_empty() {
                        let (made, ended) = child(rest, |n, ms, there| {
                            if ms >= SLOW_MS {
                                let _ = writeln!(lock(&slow_out), "\n{} {ms:.0}", keys[n]);
                            }
                            let mut state = lock(&state);
                            state.0.push(ms);
                            state.1 += usize::from(!there);
                            let count = state.0.len();
                            if count % 1000 == 0 {
                                println!("{count} of {}, {:.0} s", all.len(), began.elapsed().as_secs_f64());
                            }
                            drop(state);
                            // The third field is the real answer: a pipeline
                            // that had no host pipeline was only attempted.
                            let _ = writeln!(lock(&done_out), "{fingerprint} {} {}", keys[n], u8::from(there));
                        });
                        rest = &rest[made.min(rest.len())..];
                        match (ended, rest.split_first()) {
                            (Some(why), Some((&n, after))) => {
                                // The one it was at.
                                println!("pipeline {n} {}: {why}", keys[n]);
                                let _ = writeln!(lock(&bad_out), "{} {why}", keys[n]);
                                lock(&state).2 += 1;
                                rest = after;
                            }
                            _ => break,
                        }
                    }
                }
            });
        }
    });
    let (mut times, refused, crashed) = state.into_inner().unwrap_or_else(|e| e.into_inner());
    times.sort_by(f64::total_cmp);
    let at = |q: f64| times.get((times.len() as f64 * q) as usize).copied().unwrap_or(0.0);
    println!(
        "{} made in {:.0} s ({refused} have no host pipeline, {crashed} ended their process); ms each: median {:.1}, p90 {:.1}, p99 {:.1}, most {:.0}, sum {:.0} s",
        times.len(),
        began.elapsed().as_secs_f64(),
        at(0.5),
        at(0.9),
        at(0.99),
        times.last().copied().unwrap_or(0.0),
        times.iter().sum::<f64>() / 1e3
    );
    Ok(())
}

/// `victory preload`'s last step: the pipelines a run makes while it loads
/// (the early list) and those that take a second or more, made again in this
/// process and stored in the host pipeline library the runs load at their
/// start. `run` made them in processes of their own first, so the driver has
/// them and they come quickly; those that ended a process are left out. Not
/// all the known ones: one process holding the compiler's memory for 88,000
/// pipelines is what `AT_ONCE` keeps `run` from.
pub fn into_library(jobs: Option<usize>) -> Result<()> {
    let dir = folder()?;
    let cfg = victory_core::Config::load()?;
    known::use_library(cfg.cache_subdir("shaders")?);
    let keys = known::keys(&dir);
    let bad = key_set(&dir.join(WARM_BAD));
    let early = key_set(&dir.join(EARLY));
    let slow = key_set(&dir.join(SLOW));
    let mut all: Vec<usize> = (0..keys.len())
        .filter(|&n| !bad.contains(&keys[n]) && (early.contains(&keys[n]) || slow.contains(&keys[n])))
        .collect();
    all.sort_by_key(|&n| (!early.contains(&keys[n]), &keys[n]));
    let threads = jobs.unwrap_or_else(|| std::thread::available_parallelism().map_or(4, |n| n.get()) * 2 / 3).max(1);
    println!("into the pipeline library: {} pipelines (loading and slow ones), {threads} threads", all.len());
    let began = Instant::now();
    let fingerprint = fingerprint();
    let done_out = Mutex::new(
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join(LIBRARY_DONE))?,
    );
    let (count, made) = (AtomicUsize::new(0), AtomicUsize::new(0));
    std::thread::scope(|s| {
        for t in 0..threads {
            let these: Vec<usize> = all.iter().copied().skip(t).step_by(threads).collect();
            let (count, made, done_out, total, dir, fingerprint, keys) =
                (&count, &made, &done_out, all.len(), &dir, &fingerprint, &keys);
            s.spawn(move || {
                known::make(dir, &these, |n, came| {
                    let Some((_, there)) = came else { return };
                    if there {
                        let _ = writeln!(lock(done_out), "{fingerprint} {}", keys[n]);
                    }
                    made.fetch_add(usize::from(there), Ordering::Relaxed);
                    let n = count.fetch_add(1, Ordering::Relaxed) + 1;
                    if n.is_multiple_of(500) {
                        println!("{n} of {total} in the library, {:.0} s", began.elapsed().as_secs_f64());
                    }
                });
            });
        }
    });
    known::keep_library();
    println!(
        "{} of {} in the pipeline library in {:.0} s",
        made.load(Ordering::Relaxed),
        all.len(),
        began.elapsed().as_secs_f64()
    );
    Ok(())
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Has a process make `these`; how many it made, and how it ended if not well.
fn child(these: &[usize], mut each: impl FnMut(usize, f64, bool)) -> (usize, Option<String>) {
    let list: Vec<String> = these.iter().map(usize::to_string).collect();
    let spawned = std::env::current_exe().and_then(|exe| {
        use std::os::windows::process::CommandExt;
        const IDLE_PRIORITY_CLASS: u32 = 0x40;
        Command::new(exe)
            .args(["warm", "--these", &list.join(",")])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(IDLE_PRIORITY_CLASS)
            .spawn()
    });
    let Ok(mut process) = spawned else { return (these.len(), None) };
    let Some(out) = process.stdout.take() else { return (these.len(), None) };
    let process = Mutex::new(process);
    let (heard, over) = (Mutex::new(Instant::now()), AtomicBool::new(false));
    let hung = AtomicBool::new(false);
    let mut made = 0;
    std::thread::scope(|s| {
        s.spawn(|| {
            while !over.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(500));
                if lock(&heard).elapsed() > LONGEST {
                    hung.store(true, Ordering::Relaxed);
                    let _ = lock(&process).kill();
                    return;
                }
            }
        });
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            *lock(&heard) = Instant::now();
            let mut words = line.split(' ');
            if words.next() == Some("made")
                && let (Some(n), Some(ms), Some(there)) = (words.next(), words.next(), words.next())
                && let (Ok(n), Ok(ms)) = (n.parse(), ms.parse())
            {
                made += 1;
                each(n, ms, there == "1");
            }
        }
        over.store(true, Ordering::Relaxed);
    });
    let status = lock(&process).wait();
    let well = status.as_ref().is_ok_and(|s| s.success());
    if well {
        return (these.len(), None);
    }
    let why = if hung.load(Ordering::Relaxed) {
        format!("hung for {} s", LONGEST.as_secs())
    } else {
        status.map_or_else(|e| e.to_string(), |s| format!("{s}"))
    };
    (made, Some(why))
}

/// What such a process does.
fn make(dir: &Path, these: &str) -> Result<()> {
    let these: Vec<usize> = these.split(',').map(|n| n.parse().context("--these")).collect::<Result<_>>()?;
    let cfg = victory_core::Config::load()?;
    victory_hle::known_pipelines::use_translations(cfg.cache_subdir("shaders")?);
    let mut out = std::io::stdout();
    known::make(dir, &these, |n, came| {
        let told = match came {
            None => writeln!(out, "at {n}"),
            Some((ms, there)) => writeln!(out, "made {n} {ms:.2} {}", u8::from(there)),
        };
        if told.and_then(|()| out.flush()).is_err() {
            // Whoever asked is gone.
            std::process::exit(1);
        }
    });
    // Without what a run's end does (nothing to save, the host's threads).
    let _ = out.flush();
    std::process::exit(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    fn test_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "victory-warm-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn only_pipelines_that_were_made_count_as_done() {
        let dir = test_dir();
        let file = dir.join(WARM_DONE);
        std::fs::write(
            &file,
            "abc made1 1\nabc refused 0\nabc attempted\nother made2 1\n",
        )
        .unwrap();
        let done = done_set(&file, "abc");
        assert!(done.contains("made1"));
        assert!(!done.contains("refused"));
        assert!(!done.contains("attempted"));
        assert!(!done.contains("made2"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn readiness_needs_every_required_pipeline() {
        let mut state = CacheState {
            fingerprint: "abc".to_owned(),
            warm_ready: 3,
            warm_required: 3,
            library_ready: 2,
            library_required: 2,
            books: true,
            library_blob: true,
        };
        assert!(state.complete());
        state.library_ready = 1;
        assert!(!state.complete());
        state.library_ready = 2;
        state.warm_required = 4;
        assert!(!state.complete());
        state.warm_ready = 4;
        state.books = false;
        assert!(!state.complete());
        state.books = true;
        state.library_blob = false;
        assert!(!state.complete());
    }

    #[test]
    fn a_marker_describes_the_counts_it_proves() {
        let state = CacheState {
            fingerprint: "abc".to_owned(),
            warm_ready: 3,
            warm_required: 3,
            library_ready: 2,
            library_required: 2,
            books: true,
            library_blob: true,
        };
        let text = state.text();
        assert!(text.contains("fingerprint=abc\n"));
        assert!(text.contains("warm=3/3\n"));
        assert!(text.contains("library=2/2\n"));
    }
}
