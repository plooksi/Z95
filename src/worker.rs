use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

use eframe::egui;

use crate::f95::{self, ThreadInfo};

/// Pause between requests so the app never hammers the site.
const DELAY_BETWEEN_REQUESTS: Duration = Duration::from_millis(1500);

pub struct CheckRequest {
    pub id: u64,
    pub url: String,
}

pub struct CheckResponse {
    pub id: u64,
    pub result: Result<ThreadInfo, String>,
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
            let client = f95::build_client();

            for req in req_rx {
                let result = match &client {
                    Ok(c) => f95::fetch_thread(c, &req.url),
                    Err(e) => Err(e.clone()),
                };

                if res_tx.send(CheckResponse { id: req.id, result }).is_err() {
                    break; // UI has gone away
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
