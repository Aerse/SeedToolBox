//! Every upload and download, shared by all file panels and the transfer list.

use std::path::PathBuf;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::FutureExt;
use futures::future::BoxFuture;

use crate::sftp::Progress;
use crate::ssh;

type Work = Arc<dyn Fn(Arc<Progress>) -> BoxFuture<'static, anyhow::Result<()>> + Send + Sync>;

#[derive(Clone, PartialEq, Debug)]
pub enum State {
    Running,
    Done,
    Failed(String),
}

pub struct Job {
    pub upload: bool,
    pub name: String,
    pub server: String,
    pub local: PathBuf,
    pub remote: String,
    pub progress: Arc<Progress>,
    started: Instant,
    /// The outcome and how long it took.
    end: Mutex<Option<(State, Duration)>>,
    work: Work,
}

impl Job {
    pub fn state(&self) -> State {
        self.end
            .lock()
            .unwrap()
            .as_ref()
            .map_or(State::Running, |e| e.0.clone())
    }

    pub fn active(&self) -> bool {
        self.state() == State::Running
    }

    /// Bytes per second since the start, or over the whole run once finished.
    pub fn speed(&self) -> u64 {
        let time = self
            .end
            .lock()
            .unwrap()
            .as_ref()
            .map_or_else(|| self.started.elapsed(), |e| e.1);
        (self.progress.done.load(Relaxed) as f64 / time.as_secs_f64().max(0.2)) as u64
    }

    pub fn cancel(&self) {
        self.progress.cancel.store(true, Relaxed);
    }
}

/// Newest first.
static ALL: Mutex<Vec<Arc<Job>>> = Mutex::new(Vec::new());

pub fn all() -> Vec<Arc<Job>> {
    ALL.lock().unwrap().clone()
}

pub fn active() -> usize {
    ALL.lock().unwrap().iter().filter(|j| j.active()).count()
}

pub fn clear_finished() {
    ALL.lock().unwrap().retain(|j| j.active());
}

pub fn remove(job: &Arc<Job>) {
    job.cancel();
    ALL.lock().unwrap().retain(|j| !Arc::ptr_eq(j, job));
}

pub struct Spec {
    pub upload: bool,
    pub name: String,
    pub server: String,
    pub local: PathBuf,
    pub remote: String,
}

/// Starts `work` on the network runtime and lists it. `work` is kept so it can be retried.
pub fn start<F>(spec: Spec, work: impl Fn(Arc<Progress>) -> F + Send + Sync + 'static) -> Arc<Job>
where
    F: Future<Output = anyhow::Result<()>> + Send + 'static,
{
    run(spec, Arc::new(move |progress| work(progress).boxed()))
}

pub fn retry(job: &Arc<Job>) {
    remove(job);
    let spec = Spec {
        upload: job.upload,
        name: job.name.clone(),
        server: job.server.clone(),
        local: job.local.clone(),
        remote: job.remote.clone(),
    };
    run(spec, job.work.clone());
}

fn run(spec: Spec, work: Work) -> Arc<Job> {
    let job = Arc::new(Job {
        upload: spec.upload,
        name: spec.name,
        server: spec.server,
        local: spec.local,
        remote: spec.remote,
        progress: Arc::new(Progress::default()),
        started: Instant::now(),
        end: Mutex::new(None),
        work,
    });
    ALL.lock().unwrap().insert(0, job.clone());
    let running = job.clone();
    ssh::RUNTIME.spawn(async move {
        let state = match (running.work)(running.progress.clone()).await {
            Ok(()) => State::Done,
            Err(error) => State::Failed(format!("{error:#}")),
        };
        *running.end.lock().unwrap() = Some((state, running.started.elapsed()));
    });
    job
}

fn downloads() -> PathBuf {
    PathBuf::from(std::env::var("USERPROFILE").unwrap_or_default()).join("Downloads")
}

/// Where the last download went; the Downloads folder until there is one.
static LAST_FOLDER: Mutex<Option<PathBuf>> = Mutex::new(None);

pub fn last_folder() -> PathBuf {
    let last = LAST_FOLDER.lock().ok().and_then(|f| f.clone());
    last.unwrap_or_else(downloads)
}

pub fn set_last_folder(folder: PathBuf) {
    if let Ok(mut last) = LAST_FOLDER.lock() {
        *last = Some(folder);
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn wait(job: &Job) -> State {
        while job.active() {
            std::thread::sleep(Duration::from_millis(5));
        }
        job.state()
    }

    #[test]
    fn lists_retries_and_clears() {
        let tries = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let spec = Spec {
            upload: true,
            name: "a".into(),
            server: "s".into(),
            local: "a".into(),
            remote: "/a".into(),
        };
        let counter = tries.clone();
        let first = start(spec, move |_| {
            let n = counter.fetch_add(1, Relaxed);
            async move {
                anyhow::ensure!(n > 0, "不行");
                Ok(())
            }
        });
        assert_eq!(wait(&first), State::Failed("不行".into()));
        retry(&first);
        let mine = || {
            all()
                .into_iter()
                .filter(|j| j.server == "s")
                .collect::<Vec<_>>()
        };
        assert_eq!(mine().len(), 1);
        assert_eq!(wait(&mine()[0]), State::Done);
        assert_eq!(tries.load(Relaxed), 2);
        clear_finished();
        assert!(mine().is_empty());
    }
}
