//! The worker owns the only QuickJS runtime. Actions that may ask the user
//! for input run asynchronously. The UI receives each prompt and returns the
//! response through its own channel while continuing to service window events.
use super::{alert, build_alert_request, initial_alert_values, modal};
use crate::{
    pdf::Pdf,
    runtime::{HostCapabilities, InteractionHandler, Runtime},
};
use anyhow::{bail, Result};
use eframe::egui;
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, OnceLock,
    },
};

pub(super) enum DialogEvent {
    Present {
        request: Value,
        is_alert: bool,
        reply_tx: mpsc::Sender<Result<Value>>,
    },
    PopAlert,
}

pub(super) struct DesktopBridge {
    egui_ctx: OnceLock<egui::Context>,
    event_tx: mpsc::Sender<DialogEvent>,
    closed: AtomicBool,
    interactive_action: AtomicBool,
}

impl DesktopBridge {
    pub(super) fn new(event_tx: mpsc::Sender<DialogEvent>) -> Self {
        Self {
            egui_ctx: OnceLock::new(),
            event_tx,
            closed: AtomicBool::new(false),
            interactive_action: AtomicBool::new(false),
        }
    }

    pub(super) fn attach_context(&self, ctx: &egui::Context) {
        self.egui_ctx.get_or_init(|| ctx.clone());
    }

    fn request_repaint(&self) {
        if let Some(ctx) = self.egui_ctx.get() {
            ctx.request_repaint();
        }
    }

    pub(super) fn mark_closed(&self) {
        self.closed.store(true, Ordering::Relaxed);
    }

    fn present(&self, request: &Value, is_alert: bool) -> Result<Value> {
        if self.closed.load(Ordering::Relaxed) {
            return Ok(json!({"result":"cancel","values":request["values"]}));
        }
        let Some(ctx) = self.egui_ctx.get() else {
            return modal(request);
        };
        // A synchronous query blocks the UI thread. Even a property read can
        // invoke PDF JavaScript, so never wait for that thread to answer here.
        if !self.interactive_action.load(Ordering::Relaxed) {
            bail!("Cannot open a dialog during a synchronous reader query");
        }
        let (reply_tx, reply_rx) = mpsc::channel();
        if self
            .event_tx
            .send(DialogEvent::Present {
                request: request.clone(),
                is_alert,
                reply_tx,
            })
            .is_err()
        {
            return Ok(json!({"result":"cancel","values":request["values"]}));
        }
        ctx.request_repaint();
        match reply_rx.recv() {
            Ok(reply) => reply,
            Err(_) => Ok(json!({"result":"cancel","values":request["values"]})),
        }
    }
}

struct AlertPopGuard<'a>(&'a DesktopBridge);
impl Drop for AlertPopGuard<'_> {
    fn drop(&mut self) {
        let _ = self.0.event_tx.send(DialogEvent::PopAlert);
        self.0.request_repaint();
    }
}

impl InteractionHandler for DesktopBridge {
    fn modal(&self, request: &Value) -> Result<Value> {
        self.present(request, false)
    }

    fn alert(&self, value: &Value) -> Result<Value> {
        if self.closed.load(Ordering::Relaxed) {
            let kind = value["nType"].as_i64().unwrap_or(0);
            let button = match kind {
                1 | 3 => 2,
                2 => 4,
                _ => 1,
            };
            return Ok(json!({"button": button, "checked": initial_alert_values(value)["ckbx"]}));
        }
        if self.egui_ctx.get().is_none() {
            return alert(value);
        }
        if !self.interactive_action.load(Ordering::Relaxed) {
            bail!("Cannot open an alert during a synchronous reader query");
        }
        let _guard = AlertPopGuard(self);
        let mut values = initial_alert_values(value);
        loop {
            let (kind, request) = build_alert_request(value, &values);
            let reply = self.present(&request, true)?;
            if let Some(v) = reply.get("values") {
                values = v.clone();
            }
            let event = reply["event"].as_str().unwrap_or("");
            if let Some(n) = event
                .strip_prefix("btn")
                .and_then(|s| s.parse::<i32>().ok())
            {
                return Ok(json!({"button": n, "checked": values["ckbx"]}));
            }
            if reply["result"] == "cancel" {
                let button = match kind {
                    1 | 3 => 2,
                    2 => 4,
                    _ => 1,
                };
                return Ok(json!({"button": button, "checked": values["ckbx"]}));
            }
        }
    }

    fn launch_url(&self, url: &str, _new_frame: bool) -> Result<bool> {
        crate::platform::open_url_detached(url)?;
        Ok(true)
    }
}

type RuntimeTask = Box<dyn FnOnce(&Runtime) + Send>;

pub(super) enum ActionCompletion {
    Standard {
        result: Result<()>,
        committed_draft: bool,
        select_field: Option<String>,
        refresh_combat: bool,
        reveal_canvas_editor: bool,
        close_canvas_editor: bool,
        target_editor_location: Option<(Option<usize>, Option<i32>)>,
        mark_unsaved: bool,
        target_page: Option<i32>,
    },
    WorkerStopped,
    Timer {
        result: Result<()>,
    },
    SaveCopy {
        target: PathBuf,
        result: Result<()>,
        committed_draft: bool,
        close_after: bool,
        in_place: bool,
    },
    Smoke {
        result: Result<()>,
        diagnostics: Value,
        print_smoke: bool,
    },
}

pub(super) struct DesktopRuntime {
    cmd_tx: Option<mpsc::Sender<RuntimeTask>>,
    done_tx: mpsc::Sender<ActionCompletion>,
    done_rx: mpsc::Receiver<ActionCompletion>,
    bridge: Arc<DesktopBridge>,
    busy: bool,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl DesktopRuntime {
    pub(super) fn spawn(
        pdf: Arc<Pdf>,
        dialogs: Vec<Value>,
        alerts: Vec<Value>,
        bridge: Arc<DesktopBridge>,
    ) -> Result<Self> {
        let (cmd_tx, cmd_rx) = mpsc::channel::<RuntimeTask>();
        let (done_tx, done_rx) = mpsc::channel::<ActionCompletion>();
        let (init_tx, init_rx) = mpsc::channel::<Result<()>>();
        let worker_bridge = Arc::clone(&bridge);
        let worker = std::thread::Builder::new()
            .name("mpmb-runtime".into())
            .spawn(move || {
                let rt = match Runtime::new_with_capabilities(
                    &pdf,
                    dialogs,
                    alerts,
                    true,
                    None,
                    None,
                    Some(worker_bridge),
                    HostCapabilities::desktop(),
                )
                .and_then(|rt| {
                    let start = std::time::Instant::now();
                    rt.js.with(|ctx| {
                        let host: rquickjs::Object = ctx.globals().get("__host")?;
                        host.set(
                            "desktopNow",
                            rquickjs::Function::new(ctx.clone(), move || {
                                start.elapsed().as_secs_f64() * 1000.0
                            })?,
                        )
                    })?;
                    Ok(rt)
                }) {
                    Ok(rt) => {
                        let _ = init_tx.send(Ok(()));
                        rt
                    }
                    Err(err) => {
                        let _ = init_tx.send(Err(err));
                        return;
                    }
                };
                while let Ok(task) = cmd_rx.recv() {
                    task(&rt);
                }
            })?;
        match init_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                cmd_tx: Some(cmd_tx),
                done_tx,
                done_rx,
                bridge,
                busy: false,
                worker: Some(worker),
            }),
            Ok(Err(err)) => {
                let _ = worker.join();
                Err(err)
            }
            Err(_) => {
                let _ = worker.join();
                bail!("runtime worker failed to initialize")
            }
        }
    }

    pub(super) fn is_busy(&self) -> bool {
        self.busy
    }

    // Stopped workers cannot take input, but unlike busy workers they
    // must never block the close prompt while waiting for completion.
    pub(super) fn is_available(&self) -> bool {
        !self.busy && self.cmd_tx.is_some()
    }

    pub(super) fn call<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Runtime) -> T + Send + 'static,
    ) -> Result<T> {
        if self.busy {
            bail!("The reader is waiting for a document action");
        }
        let Some(tx) = &self.cmd_tx else {
            bail!("runtime worker stopped");
        };
        let (reply_tx, reply_rx) = mpsc::channel();
        tx.send(Box::new(move |rt| {
            let _ = reply_tx.send(f(rt));
        }))
        .map_err(|_| anyhow::anyhow!("runtime worker disconnected"))?;
        reply_rx
            .recv()
            .map_err(|_| anyhow::anyhow!("runtime worker did not reply"))
    }

    pub(super) fn start_action(
        &mut self,
        f: impl FnOnce(&Runtime) -> ActionCompletion + Send + 'static,
    ) -> bool {
        if self.busy {
            return false;
        }
        let Some(tx) = &self.cmd_tx else {
            return false;
        };
        let done_tx = self.done_tx.clone();
        let bridge = Arc::clone(&self.bridge);
        self.busy = true;
        if tx
            .send(Box::new(move |rt| {
                bridge.interactive_action.store(true, Ordering::Relaxed);
                let completion = f(rt);
                bridge.interactive_action.store(false, Ordering::Relaxed);
                let _ = done_tx.send(completion);
                bridge.request_repaint();
            }))
            .is_err()
        {
            self.busy = false;
            return false;
        }
        true
    }

    pub(super) fn try_finish_action(&mut self) -> Option<ActionCompletion> {
        let done = match self.done_rx.try_recv() {
            Ok(done) => done,
            Err(_)
                if self.cmd_tx.is_some()
                    && self.worker.as_ref().is_some_and(|w| w.is_finished()) =>
            {
                self.cmd_tx.take();
                ActionCompletion::WorkerStopped
            }
            Err(_) => return None,
        };
        self.busy = false;
        Some(done)
    }
}

impl Drop for DesktopRuntime {
    fn drop(&mut self) {
        self.bridge.mark_closed();
        self.cmd_tx.take();
        // A pending dialog owns a reply channel in the UI. On forced window
        // teardown let the receiver and slots drop before the worker exits.
        if self.busy {
            return;
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
