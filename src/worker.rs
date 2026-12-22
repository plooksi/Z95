use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread;
use std::time::Duration;

use eframe::egui;

use crate::f95::{self, ThreadCandidate, ThreadInfo};

/// Pause between requests so the app never hammers the site. Applied
/// between every pair of network requests — single checks, batch checker
/// chunks and their page fallbacks alike (the batch path paces its own
/// requests with this same pause; this covers the seams around it, and
/// candidate verification now paces internally too — see
/// `f95::verify_thread_candidates`).
const DELAY_BETWEEN_REQUESTS: Duration = Duration::from_millis(1500);

pub enum CheckKind {
    /// Fetch one thread by its known URL and read its title/version.
    Thread { id: u64, url: String },
    /// Check many threads at once (game id + known URL per game): the
    /// version tracker is asked in batches of ids rather than per game,
    /// untracked games fall back to their thread page, and one response is
    /// emitted per game as its result is known.
    Threads { threads: Vec<(u64, String)> },
    /// Search for a game's F95Zone thread by name (the game has no URL
    /// yet). `version` is the installed version as typed/guessed at
    /// submit time: a ranking signal only (a thread whose bracketed
    /// version matches it beats an otherwise-equal sequel/other thread).
    FindThread {
        id: u64,
        name: String,
        version: String,
    },
    /// Verify already-found search candidates for a game (read from the
    /// embedded browser after the user passed DuckDuckGo's bot check —
    /// see `crate::webview`): the same fetch-and-check `FindThread` ends
    /// with, without redoing the search itself.
    VerifyCandidates {
        id: u64,
        name: String,
        version: String,
        candidates: Vec<ThreadCandidate>,
    },
}

impl CheckKind {
    /// Every game id a response must be emitted for (for panic recovery:
    /// a request that panics mid-flight still owes each of its games an
    /// error response, or the caller waits on it forever).
    fn target_ids(&self) -> Vec<u64> {
        match self {
            CheckKind::Thread { id, .. } | CheckKind::FindThread { id, .. } => vec![*id],
            CheckKind::VerifyCandidates { id, .. } => vec![*id],
            CheckKind::Threads { threads } => threads.iter().map(|(id, _)| *id).collect(),
        }
    }
}

pub struct CheckRequest {
    pub kind: CheckKind,
}

pub enum CheckOutcome {
    Thread(ThreadInfo),
    FoundThread(ThreadCandidate),
}

pub struct CheckResponse {
    pub id: u64,
    pub result: Result<CheckOutcome, String>,
}

/// One poll of the response channel: a response, nothing yet, or the
/// worker thread is gone (its sender was dropped). The dead case must
/// be distinguishable from "nothing yet": a panicked/exited worker with
/// an empty channel otherwise looks exactly like a slow network, and
/// every game stays "Checking…" forever.
pub enum WorkerPoll {
    Response(CheckResponse),
    Empty,
    Dead,
}

/// Owns a background thread that performs network requests so the UI never blocks.
pub struct Worker {
    requests: Sender<CheckRequest>,
    responses: Receiver<CheckResponse>,
}

impl Worker {
    pub fn spawn(ctx: egui::Context) -> Self {
        let (req_tx, req_rx) = mpsc::channel::<CheckRequest>();
        let (res_tx, res_rx) = mpsc::channel::<CheckResponse>();

        let spawned = thread::Builder::new()
            .name("z95-worker".into())
            .spawn(move || {
                let thread_client = f95::build_client();
                let search_client = f95::build_search_client();
                let pace = || thread::sleep(DELAY_BETWEEN_REQUESTS);

                'requests: for req in req_rx {
                    let target_ids = req.kind.target_ids();
                    // A panic in any single request must not kill the
                    // worker (which would strand every later submit):
                    // recover, report an error to each target game, and
                    // keep serving.
                    let outcome = catch_unwind(AssertUnwindSafe(|| {
                        match req.kind {
                            CheckKind::Thread { id, url } => {
                                let result = match &thread_client {
                                    Ok(c) => {
                                        f95::fetch_thread(c, &url).map(CheckOutcome::Thread)
                                    }
                                    Err(e) => Err(e.clone()),
                                };
                                res_tx.send(CheckResponse { id, result }).is_ok()
                            }
                            CheckKind::Threads { threads } => match &thread_client {
                                Ok(c) => {
                                    let mut emit = |id: u64,
                                                      result: Result<ThreadInfo, String>| {
                                        let sent = res_tx
                                            .send(CheckResponse {
                                                id,
                                                result: result.map(CheckOutcome::Thread),
                                            })
                                            .is_ok();
                                        if sent {
                                            ctx.request_repaint();
                                        }
                                        sent
                                    };
                                    f95::fetch_threads(c, &threads, &pace, &mut emit)
                                }
                                Err(e) => {
                                    let mut sent = true;
                                    for (id, _) in &threads {
                                        sent = res_tx
                                            .send(CheckResponse {
                                                id: *id,
                                                result: Err(e.clone()),
                                            })
                                            .is_ok();
                                        if !sent {
                                            break;
                                        }
                                        ctx.request_repaint();
                                    }
                                    sent
                                }
                            },
                            CheckKind::FindThread { id, name, version } => {
                                // The search runs on the search client;
                                // candidate verification fetches F95Zone
                                // pages and must use the thread client
                                // (host-confined redirects) — see
                                // `f95::fetch_thread_link`.
                                let result = match (&search_client, &thread_client) {
                                    (Ok(search), Ok(thread)) => {
                                        f95::fetch_thread_link(search, thread, &name, &version, &pace)
                                            .map(CheckOutcome::FoundThread)
                                    }
                                    (Err(e), _) | (_, Err(e)) => Err(e.clone()),
                                };
                                res_tx.send(CheckResponse { id, result }).is_ok()
                            }
                            CheckKind::VerifyCandidates {
                                id,
                                name,
                                version,
                                candidates,
                            } => {
                                // Verifying fetches F95Zone thread pages (and the
                                // version checker), so it uses the thread client —
                                // with its host-confined redirects — not the search
                                // one. Paced and capped internally.
                                let result = match &thread_client {
                                    Ok(c) => f95::verify_thread_candidates(
                                        c,
                                        &name,
                                        &version,
                                        &candidates,
                                        &pace,
                                    )
                                    .map(CheckOutcome::FoundThread),
                                    Err(e) => Err(e.clone()),
                                };
                                res_tx.send(CheckResponse { id, result }).is_ok()
                            }
                        }
                    }));
                    let sent = match outcome {
                        Ok(sent) => sent,
                        Err(_) => {
                            eprintln!("z95: background worker recovered from a panic");
                            let mut sent = true;
                            for id in &target_ids {
                                sent = res_tx
                                    .send(CheckResponse {
                                        id: *id,
                                        result: Err(
                                            "the background check failed internally — \
                                             try again"
                                                .into(),
                                        ),
                                    })
                                    .is_ok();
                                if !sent {
                                    break;
                                }
                                ctx.request_repaint();
                            }
                            sent
                        }
                    };
                    if !sent {
                        break 'requests; // UI has gone away
                    }
                    ctx.request_repaint();
                    thread::sleep(DELAY_BETWEEN_REQUESTS);
                }
            });
        if let Err(e) = spawned {
            eprintln!("z95: could not start the background worker thread: {e}");
        }

        Self {
            requests: req_tx,
            responses: res_rx,
        }
    }

    /// Queues a request. Returns `Err` when the worker thread is gone
    /// (channel closed): callers must roll back any "busy"/pending state
    /// they set for the request instead of waiting for a response that
    /// will never come.
    pub fn submit(&self, req: CheckRequest) -> Result<(), String> {
        self.requests
            .send(req)
            .map_err(|_| "the background worker is no longer running".to_string())
    }

    /// Polls for one response without blocking. `Dead` means the worker
    /// thread has exited (or never started): no queued work will ever be
    /// answered.
    pub fn try_recv(&self) -> WorkerPoll {
        match self.responses.try_recv() {
            Ok(response) => WorkerPoll::Response(response),
            Err(TryRecvError::Empty) => WorkerPoll::Empty,
            Err(TryRecvError::Disconnected) => WorkerPoll::Dead,
        }
    }
}
