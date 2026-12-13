use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

use eframe::egui;

use crate::f95::{self, ThreadCandidate, ThreadInfo};

/// Pause between requests so the app never hammers the site. Applied
/// between every pair of network requests — single checks, batch checker
/// chunks and their page fallbacks alike (the batch path paces its own
/// requests with this same pause; this covers the seams around it).
const DELAY_BETWEEN_REQUESTS: Duration = Duration::from_millis(1500);

pub enum CheckKind {
    /// Fetch one thread by its known URL and read its title/version.
    Thread { id: u64, url: String },
    /// Check many threads at once (game id + known URL per game): the
    /// version tracker is asked in batches of ids rather than per game,
    /// untracked games fall back to their thread page, and one response is
    /// emitted per game as its result is known.
    Threads { threads: Vec<(u64, String)> },
    /// Search for a game's F95Zone thread by name (the game has no URL yet).
    FindThread { id: u64, name: String },
    /// Verify already-found search candidates for a game (read from the
    /// embedded browser after the user passed DuckDuckGo's bot check —
    /// see `crate::webview`): the same fetch-and-check `FindThread` ends
    /// with, without redoing the search itself.
    VerifyCandidates {
        id: u64,
        name: String,
        candidates: Vec<ThreadCandidate>,
    },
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

/// Owns a background thread that performs network requests so the UI never blocks.
pub struct Worker {
    requests: Sender<CheckRequest>,
    responses: Receiver<CheckResponse>,
}

impl Worker {
    pub fn spawn(ctx: egui::Context) -> Self {
        let (req_tx, req_rx) = mpsc::channel::<CheckRequest>();
        let (res_tx, res_rx) = mpsc::channel::<CheckResponse>();

        thread::spawn(move || {
            let thread_client = f95::build_client();
            let search_client = f95::build_search_client();

            'requests: for req in req_rx {
                // False once the UI has gone away and there is nobody left
                // to report to (a batch reports once per game).
                let sent = match req.kind {
                    CheckKind::Thread { id, url } => {
                        let result = match &thread_client {
                            Ok(c) => f95::fetch_thread(c, &url).map(CheckOutcome::Thread),
                            Err(e) => Err(e.clone()),
                        };
                        res_tx.send(CheckResponse { id, result }).is_ok()
                    }
                    CheckKind::Threads { threads } => match &thread_client {
                        Ok(c) => {
                            let mut emit = |id: u64, result: Result<ThreadInfo, String>| {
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
                            let pace = || thread::sleep(DELAY_BETWEEN_REQUESTS);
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
                    CheckKind::FindThread { id, name } => {
                        let result = match &search_client {
                            Ok(c) => {
                                f95::fetch_thread_link(c, &name).map(CheckOutcome::FoundThread)
                            }
                            Err(e) => Err(e.clone()),
                        };
                        res_tx.send(CheckResponse { id, result }).is_ok()
                    }
                    CheckKind::VerifyCandidates {
                        id,
                        name,
                        candidates,
                    } => {
                        // Verifying fetches F95Zone thread pages (and the
                        // version checker), so it uses the thread client —
                        // with its host-confined redirects — not the search
                        // one.
                        let result = match &thread_client {
                            Ok(c) => f95::verify_thread_candidates(c, &name, &candidates)
                                .map(CheckOutcome::FoundThread),
                            Err(e) => Err(e.clone()),
                        };
                        res_tx.send(CheckResponse { id, result }).is_ok()
                    }
                };
                if !sent {
                    break 'requests; // UI has gone away
                }
                ctx.request_repaint();
                thread::sleep(DELAY_BETWEEN_REQUESTS);
            }
        });

        Self {
            requests: req_tx,
            responses: res_rx,
        }
    }

    pub fn submit(&self, req: CheckRequest) {
        let _ = self.requests.send(req);
    }

    pub fn try_recv(&self) -> Option<CheckResponse> {
        self.responses.try_recv().ok()
    }
}
