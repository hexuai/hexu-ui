//! The git worktrees of the repository on screen, and what each takes on the disk. A thread reads and
//! measures them while the explorer shows them. Sizes persist across restarts.

use crate::folder_sizes::{FolderSize, Measured, folder_size_with_stop};
use crate::fs_stats::{WorktreeContext, WorktreeEntry, repo_worktrees};
use crate::perf;
use crate::session::{recall, remember};
use crate::state::AppState;
use crossbeam_channel::{Receiver, Sender, TryRecvError};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use crate::time::{Duration, Instant};

const KEY: &str = "worktree-sizes";
/// The sizes that are kept, over all repositories.
const MAX_SIZES: usize = 512;
/// The list is read again after this long. Sizes have a longer life, see [`Measured::is_due`].
const LIST_AGE: Duration = Duration::from_secs(60);

/// The worktrees of a repository, or the selected folder alone when it is in none.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Listing {
    /// The one that is selected, then the largest first.
    pub rows: Vec<WorktreeEntry>,
    /// Path of the main checkout, or of the git folder when the repository has no such checkout.
    pub main: String,
    pub has_main_checkout: bool,
    pub is_repository: bool,
    /// Path of the worktree that the selected folder is in.
    pub current: String,
}

enum News {
    /// The worktrees, and how many of them are going to be measured.
    Listed(Listing, usize),
    Sized(String, Option<Measured>),
}

struct Run {
    news: Receiver<News>,
    stop: Arc<AtomicBool>,
    left: usize,
    measures_all: bool,
}

#[derive(Default)]
pub struct Worktrees {
    /// The selected folder.
    folder: String,
    listing: Option<Listing>,
    listed_at: Option<Instant>,
    sizes: Option<HashMap<String, Measured>>,
    /// Folders that could not be read.
    missing: HashSet<String>,
    run: Option<Run>,
    wants_all: bool,
}

impl Worktrees {
    /// `None` until the disk was read.
    pub fn listing(&self) -> Option<&Listing> {
        self.listing.as_ref()
    }

    /// What a worktree takes on the disk, without other worktrees in its folder.
    pub fn size(&self, path: &str) -> FolderSize {
        match self.sizes.as_ref().and_then(|sizes| sizes.get(path)) {
            Some(measured) => FolderSize::Known(measured.bytes),
            None if self.run.is_some() && !self.missing.contains(path) => FolderSize::Pending,
            None => FolderSize::Missing,
        }
    }

    /// How many worktrees are being measured whose size is not known, or that the user wants
    /// measured again.
    pub fn left(&self) -> usize {
        let is_unknown = |w: &WorktreeEntry| w.exists && self.size(&w.path) == FolderSize::Pending;
        match (&self.run, &self.listing) {
            (Some(run), _) if run.measures_all => run.left,
            (Some(_), Some(listing)) => listing.rows.iter().filter(|w| is_unknown(w)).count(),
            _ => 0,
        }
    }

    /// Reads the list and measures every worktree again.
    pub fn refresh(&mut self) {
        self.stop();
        self.missing.clear();
        self.wants_all = true;
    }

    /// Ends a run. The worktree it was at is measured from the start next time.
    pub fn stop(&mut self) {
        if let Some(run) = self.run.take() {
            run.stop.store(true, Ordering::Relaxed);
            self.listed_at = None;
            self.keep_sizes();
        }
    }

    /// Takes what was read, and starts to read when the list is old or of another folder. Call it on
    /// every frame that shows the list, and [`Self::stop`] on others. Returns whether the list looks
    /// different now.
    pub fn update(&mut self, state: &AppState, ctx: &egui::Context) -> bool {
        let folder = state.selected_directory().unwrap_or_default();
        let mut changed = false;
        if folder != self.folder {
            self.stop();
            folder.clone_into(&mut self.folder);
            self.listed_at = None;
            self.move_to(folder);
            changed = true;
        }
        changed |= self.take_news();
        let is_old = self.listed_at.is_none_or(|at| at.elapsed() >= LIST_AGE);
        if self.run.is_none() && !self.folder.is_empty() && (is_old || self.wants_all) {
            self.start(WorktreeContext::from_state(state), ctx);
            changed = true;
        }
        changed
    }

    /// Keeps the list for another folder of the same repository.
    fn move_to(&mut self, folder: &str) {
        self.listing = self.listing.take().and_then(|mut listing| {
            listing.current = worktree_at(&listing.rows, Path::new(folder))?;
            listing.sort(self.sizes.as_ref()?);
            Some(listing)
        });
    }

    fn take_news(&mut self) -> bool {
        let Some(run) = &mut self.run else {
            return false;
        };
        let sizes = self.sizes.get_or_insert_default();
        let mut changed = false;
        loop {
            match run.news.try_recv() {
                Ok(News::Listed(mut listing, left)) => {
                    listing.sort(sizes);
                    self.listing = Some(listing);
                    self.listed_at = Some(Instant::now());
                    run.left = left;
                }
                Ok(News::Sized(path, measured)) => {
                    run.left = run.left.saturating_sub(1);
                    match measured {
                        Some(measured) => {
                            sizes.insert(path, measured);
                        }
                        None => {
                            sizes.remove(&path);
                            self.missing.insert(path);
                        }
                    }
                }
                Err(TryRecvError::Empty) => return changed,
                Err(TryRecvError::Disconnected) => break,
            }
            changed = true;
        }
        // Rows only change places once, not with every size.
        if let Some(listing) = &mut self.listing {
            listing.sort(sizes);
        }
        self.run = None;
        self.keep_sizes();
        true
    }

    fn keep_sizes(&mut self) {
        let Some(sizes) = &mut self.sizes else {
            return;
        };
        if sizes.len() > MAX_SIZES {
            let mut ages: Vec<i64> = sizes.values().map(|m| m.at).collect();
            ages.sort_unstable_by(|a, b| b.cmp(a));
            let oldest = ages[MAX_SIZES - 1];
            sizes.retain(|_, m| m.at >= oldest);
        }
        remember(KEY, &*sizes);
    }

    fn start(&mut self, known: WorktreeContext, ctx: &egui::Context) {
        let measures_all = std::mem::take(&mut self.wants_all);
        let sizes = self.sizes.get_or_insert_with(|| recall(KEY).unwrap_or_default());
        let skip: HashSet<String> = if measures_all {
            HashSet::new()
        } else {
            let now = jiff::Timestamp::now().as_second();
            let fresh = sizes.iter().filter(|(_, m)| !m.is_due(now)).map(|(path, _)| path);
            fresh.chain(&self.missing).cloned().collect()
        };
        let (tx, news) = crossbeam_channel::unbounded();
        let stop = Arc::new(AtomicBool::new(false));
        let run = Run { news, stop: Arc::clone(&stop), left: 0, measures_all };
        let (folder, ctx) = (PathBuf::from(&self.folder), ctx.clone());
        let spawned = std::thread::Builder::new().name("paseo-worktree-sizes".into()).spawn(move || {
            perf::lower_worker_thread_priority();
            read_and_measure(&folder, &known, &skip, &tx, &stop, &ctx);
            drop(tx);
            ctx.request_repaint();
        });
        // Also after a failure, so that not every frame tries again.
        self.listed_at = Some(Instant::now());
        match spawned {
            Ok(_) => self.run = Some(run),
            Err(error) => log::warn!("cannot read the worktrees: {error}"),
        }
    }

    #[cfg(test)]
    pub fn is_reading(&self) -> bool {
        self.run.is_some()
    }

    #[cfg(test)]
    pub fn set(&mut self, folder: &str, listing: Listing, sizes: &[(&str, u64)]) {
        let measured = |bytes| Measured { bytes, at: i64::MAX, took_secs: 0 };
        folder.clone_into(&mut self.folder);
        self.listing = Some(listing);
        self.listed_at = Some(Instant::now());
        self.sizes = Some(sizes.iter().map(|(path, bytes)| ((*path).to_owned(), measured(*bytes))).collect());
    }
}

impl Listing {
    fn sort(&mut self, sizes: &HashMap<String, Measured>) {
        let rank = |w: &WorktreeEntry| {
            (w.path == self.current, w.exists, sizes.get(&w.path).map_or(0, |m| m.bytes))
        };
        self.rows.sort_by(|a, b| rank(b).cmp(&rank(a)).then_with(|| a.name.cmp(&b.name)));
    }
}

/// The path of the worktree that holds `folder`. One can be inside another.
fn worktree_at(rows: &[WorktreeEntry], folder: &Path) -> Option<String> {
    let around = rows.iter().filter(|w| !w.path.is_empty() && folder.starts_with(&w.path));
    around.max_by_key(|w| w.path.len()).map(|w| w.path.clone())
}

fn read_and_measure(
    folder: &Path,
    known: &WorktreeContext,
    skip: &HashSet<String>,
    news: &Sender<News>,
    stop: &AtomicBool,
    ctx: &egui::Context,
) {
    let listing = read(folder, known);
    // Worktrees inside another one count for themselves only.
    let nothing: HashMap<String, u64> = listing.rows.iter().map(|w| (w.path.clone(), 0)).collect();
    let mut due: Vec<String> = listing
        .rows
        .iter()
        .filter(|w| w.exists && !skip.contains(&w.path))
        .map(|w| w.path.clone())
        .collect();
    due.sort_by_key(|path| *path != listing.current);
    if stop.load(Ordering::Relaxed) || news.send(News::Listed(listing, due.len())).is_err() {
        return;
    }
    ctx.request_repaint();
    for path in due {
        let began = Instant::now();
        let bytes = folder_size_with_stop(Path::new(&path), &nothing, stop);
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let measured = bytes.map(|bytes| Measured {
            bytes,
            at: jiff::Timestamp::now().as_second(),
            took_secs: i64::try_from(began.elapsed().as_secs()).unwrap_or(i64::MAX),
        });
        if news.send(News::Sized(path, measured)).is_err() {
            return;
        }
        ctx.request_repaint();
    }
}

fn read(folder: &Path, known: &WorktreeContext) -> Listing {
    let Ok(folder) = folder.canonicalize() else {
        return Listing::default();
    };
    // The home folder and what is above it hold too much else.
    let home = std::env::home_dir().unwrap_or_default();
    let repository = repository(&folder).filter(|(main, _)| !home.starts_with(main));
    let Some((main, git_dir)) = repository else {
        let rows: Vec<_> = (!home.starts_with(&folder)).then(|| plain_folder(&folder)).into_iter().collect();
        return Listing { current: folder.to_string_lossy().into_owned(), rows, ..Listing::default() };
    };
    let rows = repo_worktrees(&main, &git_dir, known);
    Listing {
        is_repository: true,
        current: worktree_at(&rows, &folder).unwrap_or_default(),
        has_main_checkout: main != git_dir,
        main: main.to_string_lossy().into_owned(),
        rows,
    }
}

/// The main checkout of the repository that `folder` is in, and its git folder. They are the same
/// when there is no main checkout.
fn repository(folder: &Path) -> Option<(PathBuf, PathBuf)> {
    folder.ancestors().find_map(|dir| {
        let dot_git = dir.join(".git");
        if is_git_dir(&dot_git) {
            return Some((dir.to_owned(), dot_git));
        }
        if let Ok(link) = std::fs::read_to_string(&dot_git) {
            let git_dir = dir.join(link.strip_prefix("gitdir:")?.trim()).canonicalize().ok()?;
            let Ok(common) = std::fs::read_to_string(git_dir.join("commondir")) else {
                // A submodule.
                return Some((dir.to_owned(), git_dir));
            };
            let common = git_dir.join(common.trim()).canonicalize().ok()?;
            let is_inside = common.file_name().is_some_and(|name| name == ".git");
            let main = if is_inside { common.parent()?.to_owned() } else { common.clone() };
            return Some((main, common));
        }
        is_git_dir(dir).then(|| (dir.to_owned(), dir.to_owned()))
    })
}

/// Git takes no other folder for a repository, not even one called `.git`.
fn is_git_dir(dir: &Path) -> bool {
    dir.join("HEAD").is_file() && dir.join("objects").is_dir()
}

fn plain_folder(folder: &Path) -> WorktreeEntry {
    WorktreeEntry {
        name: folder.file_name().unwrap_or_default().to_string_lossy().into_owned(),
        path: folder.to_string_lossy().into_owned(),
        exists: true,
        ..WorktreeEntry::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::process::Command;

    /// A folder for one test, removed at its end.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("hexu-ui-worktrees-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir.canonicalize().unwrap())
        }

        fn git(&self, folder: &str, args: &[&str]) {
            let set = ["-c", "user.name=t", "-c", "user.email=t@t", "-c", "protocol.file.allow=always"];
            let done = Command::new("git").args(set).args(args).current_dir(self.0.join(folder)).output().unwrap();
            assert!(done.status.success(), "{args:?}: {}", String::from_utf8_lossy(&done.stderr));
        }

        fn repo(&self, name: &str) {
            self.git("", &["init", "-q", "-b", "main", name]);
            self.git(name, &["commit", "-q", "--allow-empty", "-m", "first"]);
        }

        fn path(&self, folder: &str) -> String {
            self.0.join(folder).to_str().unwrap().to_owned()
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Keeps the test from reading the database of a daemon on this computer.
    fn nobody() -> WorktreeContext {
        WorktreeContext { server_id: Some("no such server".into()), ..Default::default() }
    }

    fn wait_for(worktrees: &mut Worktrees) {
        let began = Instant::now();
        while worktrees.run.is_some() {
            worktrees.take_news();
            assert!(began.elapsed() < Duration::from_secs(60), "the run never ended");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn each_worktree_counts_only_its_own_files_and_the_largest_follow_the_selected_one() {
        const MB: u64 = 1024 * 1024;
        let dir = Scratch::new("sizes");
        dir.repo("app");
        dir.git("app", &["worktree", "add", "-q", "-b", "outside", "../outside"]);
        dir.git("app", &["worktree", "add", "-q", "-b", "inside", ".trees/inside"]);
        dir.git("app", &["worktree", "add", "-q", "-b", "gone", "../gone"]);
        fs::remove_dir_all(dir.path("gone")).unwrap();
        for (folder, size) in [("app", MB), ("outside", 2 * MB), ("app/.trees/inside", 4 * MB)] {
            // Not zeros, which a file system can store without blocks.
            let noise: Vec<u8> = (0..size).map(|i| (i * i >> 7) as u8 ^ i as u8).collect();
            let file = fs::File::create(dir.0.join(folder).join("data")).unwrap();
            std::io::Write::write_all(&mut &file, &noise).unwrap();
            file.sync_all().unwrap();
        }
        fs::create_dir(dir.path("outside/src")).unwrap();

        let ctx = egui::Context::default();
        let mut worktrees = Worktrees { folder: dir.path("outside/src"), ..Default::default() };
        worktrees.sizes = Some(HashMap::new());
        worktrees.start(nobody(), &ctx);
        wait_for(&mut worktrees);

        let listing = worktrees.listing().unwrap().clone();
        let branches: Vec<&str> = listing.rows.iter().map(|w| w.branch.as_str()).collect();
        assert_eq!(branches, ["outside", "inside", "main", "gone"]);
        assert_eq!((listing.main, listing.current), (dir.path("app"), dir.path("outside")));
        assert!(listing.has_main_checkout);
        let size = |folder: &str| match worktrees.size(&dir.path(folder)) {
            FolderSize::Known(bytes) => bytes / MB,
            other => panic!("{folder}: {other:?}"),
        };
        assert_eq!([size("app"), size("outside"), size("app/.trees/inside")], [1, 2, 4]);
        assert!(!listing.rows[3].exists);
        assert_eq!(worktrees.size(&dir.path("gone")), FolderSize::Missing);

        // Sizes that are still good are not measured again, unless the user asks.
        worktrees.start(nobody(), &ctx);
        let measured = |worktrees: &Worktrees| {
            let run = worktrees.run.as_ref().unwrap();
            match run.news.recv_timeout(Duration::from_secs(60)).unwrap() {
                News::Listed(_, left) => left,
                News::Sized(path, _) => panic!("{path} before the list"),
            }
        };
        assert_eq!(measured(&worktrees), 0);
        wait_for(&mut worktrees);
        worktrees.refresh();
        worktrees.start(nobody(), &ctx);
        assert_eq!(measured(&worktrees), 3);
        worktrees.stop();
        assert!(worktrees.run.is_none() && worktrees.listed_at.is_none());
    }

    #[test]
    fn the_repository_is_found_from_worktrees_submodules_and_bare_repositories() {
        let dir = Scratch::new("found");
        dir.repo("app");
        dir.repo("part");
        dir.git("app", &["submodule", "add", "-q", "../part", "part"]);
        dir.git("app", &["worktree", "add", "-q", "-b", "near", "../near"]);
        // As `git worktree add --relative-paths` writes them, which older versions of git do not know.
        fs::write(dir.path("near/.git"), "gitdir: ../app/.git/worktrees/near\n").unwrap();
        fs::write(dir.path("app/.git/worktrees/near/gitdir"), "../../../../near/.git\n").unwrap();
        dir.git("", &["clone", "-q", "--bare", "part", "bare.git"]);
        dir.git("bare.git", &["worktree", "add", "-q", "-b", "far", "../far"]);
        fs::create_dir_all(dir.path("near/src/deep")).unwrap();
        fs::create_dir_all(dir.path("plain/.git")).unwrap();
        for (folder, main, git_dir) in [
            ("app", "app", "app/.git"),
            ("near/src/deep", "app", "app/.git"),
            ("app/part", "app/part", "app/.git/modules/part"),
            ("far", "bare.git", "bare.git"),
            ("bare.git", "bare.git", "bare.git"),
        ] {
            let expected = Some((dir.0.join(main), dir.0.join(git_dir)));
            assert_eq!(repository(&dir.0.join(folder)), expected, "{folder}");
        }
        assert_eq!(repository(&dir.0.join("plain")), None);
        let near = read(&dir.0.join("near/src"), &nobody());
        assert_eq!(near.current, dir.path("near"));
        assert_eq!(near.rows.iter().map(|w| w.path.clone()).collect::<Vec<_>>(), [dir.path("app"), dir.path("near")]);
        assert!(!read(&dir.0.join("far"), &nobody()).has_main_checkout);
        assert_eq!(read(&dir.0.join("no such folder"), &nobody()), Listing::default());
        let plain = read(&dir.0.join("plain"), &nobody());
        assert_eq!((plain.is_repository, plain.rows.len(), &plain.rows[0].path), (false, 1, &dir.path("plain")));
        assert_eq!(read(&std::env::home_dir().unwrap(), &nobody()).rows, []);
    }

    #[test]
    fn another_folder_keeps_the_list_only_in_the_same_repository() {
        let row = |path: &str| WorktreeEntry { path: path.into(), ..WorktreeEntry::default() };
        let rows = vec![row("/w/app"), row("/w/app/.trees/fix"), row("/w/app-two")];
        let listing = Listing { rows, current: "/w/app".into(), ..Listing::default() };
        for (folder, current) in [
            ("/w/app/.trees/fix/src", Some("/w/app/.trees/fix")),
            ("/w/app-two", Some("/w/app-two")),
            ("/w/app-three", None),
        ] {
            let mut worktrees = Worktrees::default();
            worktrees.set("/w/app", listing.clone(), &[]);
            worktrees.move_to(folder);
            assert_eq!(worktrees.listing().map(|l| l.current.as_str()), current, "{folder}");
        }
    }

    #[test]
    fn the_oldest_sizes_are_dropped() {
        let measured = |at| Measured { bytes: 1, at, took_secs: 0 };
        let sizes = (0..MAX_SIZES as i64 + 3).map(|at| (format!("/w/{at}"), measured(at))).collect();
        let mut worktrees = Worktrees { sizes: Some(sizes), ..Default::default() };
        worktrees.keep_sizes();
        let kept = worktrees.sizes.unwrap();
        assert_eq!(kept.len(), MAX_SIZES);
        assert!(!kept.contains_key("/w/2") && kept.contains_key("/w/3"));
    }
}
