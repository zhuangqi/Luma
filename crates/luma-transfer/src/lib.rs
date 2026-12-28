//! Local-only transfer engine shared by the two native hosts.
//! Discovery is an address book, never an authority for a trusted identity.
mod feedback;
mod files;
pub use feedback::Arrival;
use feedback::{Notice, Notices};
mod journal;
use journal::{Record, Ticket, Vault};
mod resume;
mod tls;
use files::*;
pub use files::{valid_received_name, Payload, MAX_IMAGE, MAX_TEXT};
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    fs,
    io::{self, Read, Write},
    net::{Shutdown, SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
        mpsc, Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};
use tls::{Identity, Session};

const SERVICE: &str = "_lumadrop._tcp.local.";
fn lan(ip: std::net::Ipv4Addr) -> bool {
    if cfg!(test) {
        ip.is_loopback()
    } else {
        ip.is_private() || ip.is_link_local()
    }
}
fn err(s: &str) -> io::Error {
    io::Error::other(s.to_owned())
}
fn clean(s: &str) -> String {
    let name = s
        .chars()
        .filter(|c| c.is_alphanumeric() || " -_.".contains(*c))
        .take(30)
        .collect::<String>();
    if name.trim().is_empty() {
        "Luma".into()
    } else {
        name
    }
}
#[derive(Clone, Default, Serialize, Deserialize)]
struct Trust {
    known: BTreeMap<String, String>,
    target: String,
}
#[derive(Clone)]
struct Endpoint {
    name: String,
    addrs: Vec<SocketAddr>,
    service: String,
    pair_ready: bool,
}
#[derive(Clone, Serialize)]
pub struct Peer {
    pub id: String,
    pub name: String,
    pub trusted: bool,
    pub online: bool,
}
#[derive(Default, Serialize)]
pub struct View {
    pub peers: Vec<Peer>,
    pub target: String,
    pub status: String,
    pub prompt: String,
    pub token: usize,
    pub pending: usize,
    #[serde(rename = "cancelToken")]
    pub cancel_token: usize,
    pub progress: i32,
    pub waiting: bool,
    pub detail: String,
    pub texts: usize,
    pub notice: String,
    pub feedback: String,
    pub arrivals: Vec<Arrival>,
    #[serde(rename = "autoHide")]
    pub auto_hide: bool,
    pub local: String,
}
struct Pair {
    pin: String,
    token: usize,
    prompt: String,
    tx: mpsc::SyncSender<bool>,
}
#[derive(Clone, Copy)]
enum Scope<'a> {
    Outgoing,
    Peer(&'a str),
    All,
}
impl Scope<'_> {
    fn outgoing(self, pin: &str) -> bool {
        !matches!(self, Self::Peer(id) if id != pin)
    }
    fn incoming(self, pin: &str) -> bool {
        !matches!(self, Self::Outgoing) && self.outgoing(pin)
    }
}
#[derive(Default)]
struct Model {
    book: resume::Book,
    #[cfg(test)]
    resumed_at: u64,
    waiting: bool,
    trust: Trust,
    peers: HashMap<String, Endpoint>,
    status: String,
    pair: Option<Pair>,
    buffered: usize,
    preparing: usize,
    accepting: usize,
    suspended: Vec<(resume::Key, i32)>,
    // The same button can switch from cancelling a group of sends to a
    // paused reception (or to another peer) while its click is in flight.
    cancel_token: usize,
    progress: i32,
    detail: String,
    texts: VecDeque<(resume::Key, String)>,
    // Only the newest live arrival is eligible. Never restore this marker from disk.
    auto_copy_from: Option<(resume::Key, String)>,
    notices: Notices,
    local: String,
    open: bool,
    port: u16,
    active: HashMap<usize, (Option<String>, TcpStream)>,
    // Cancelled jobs can still be draining behind an offline peer. Keep
    // counting them against the memory limit, but not in the UI.
    outgoing: Vec<(String, Arc<AtomicBool>)>,
}
impl Model {
    fn remove_suspended(&mut self, key: &resume::Key) -> bool {
        let n = self.suspended.len();
        self.suspended.retain(|(k, _)| k != key);
        let changed = self.suspended.len() != n;
        if changed {
            self.cancel_token += 1;
        }
        changed
    }
    fn send_flag(&mut self, pin: &str) -> Arc<AtomicBool> {
        let flag = Arc::new(AtomicBool::new(false));
        self.outgoing.push((pin.to_owned(), flag.clone()));
        flag
    }
    fn pending(&self) -> usize {
        self.outgoing
            .iter()
            .filter(|(_, flag)| !flag.load(SeqCst))
            .count()
    }
    fn finish_job(&mut self, flag: &Arc<AtomicBool>, bytes: usize) {
        self.outgoing.retain(|(_, other)| !Arc::ptr_eq(flag, other));
        if !flag.load(SeqCst) {
            self.cancel_token += 1;
        }
        self.buffered -= bytes;
    }
}
struct Shared {
    vault: std::sync::OnceLock<Vault>,
    changed: std::sync::Condvar,
    model: Mutex<Model>,
    dir: PathBuf,
    inbox: PathBuf,
    notify: Box<dyn Fn() + Send + Sync>,
    stop: AtomicBool,
    disabled: AtomicBool,
    serial: AtomicUsize,
    pair_slot: Mutex<()>,
}
struct Job {
    id: String,
    peer: Endpoint,
    body: Option<Payload>,
    cancelled: Arc<AtomicBool>,
    bytes: usize,
}
pub struct Hub {
    shared: Arc<Shared>,
    tx: mpsc::SyncSender<Job>,
    text_tx: mpsc::SyncSender<Job>,
}

impl Hub {
    pub fn start(dir: PathBuf, inbox: PathBuf, notify: impl Fn() + Send + Sync + 'static) -> Self {
        let (tx, rx) = mpsc::sync_channel(64);
        let (text_tx, text_rx) = mpsc::sync_channel(16);
        let shared = Arc::new(Shared {
            vault: Default::default(),
            changed: Default::default(),
            model: Mutex::new(Model {
                status: "正在启动快传…".into(),
                progress: -1,
                ..Default::default()
            }),
            dir,
            inbox,
            notify: Box::new(notify),
            stop: AtomicBool::new(false),
            disabled: AtomicBool::new(false),
            serial: AtomicUsize::new(1),
            pair_slot: Mutex::new(()),
        });
        let core = shared.clone();
        thread::spawn(move || {
            if let Err(e) = core.serve([rx, text_rx]) {
                core.message(format!("快传启动失败 · {e}"), Notice::Message)
            }
        });
        Self {
            shared,
            tx,
            text_tx,
        }
    }
    pub fn view(&self) -> View {
        self.snapshot(None)
    }
    fn snapshot(&self, batch: Option<Notices>) -> View {
        let m = self.shared.model.lock().unwrap();
        let mut peers: Vec<_> = m
            .trust
            .known
            .iter()
            .map(|(id, name)| Peer {
                id: id.clone(),
                name: name.clone(),
                trusted: true,
                online: m.peers.contains_key(id),
            })
            .collect();
        peers.extend(
            m.peers
                .iter()
                .filter(|(id, _)| !m.trust.known.contains_key(*id))
                .map(|(id, p)| Peer {
                    id: id.clone(),
                    name: p.name.clone(),
                    trusted: false,
                    online: true,
                }),
        );
        let pending = m.pending();
        let suspended = if pending == 0 && m.progress < 0 && !m.waiting {
            m.suspended
                .last()
                .and_then(|(key, percent)| m.trust.known.get(&key.0).map(|name| (name, *percent)))
        } else {
            None
        };
        let mut view = View {
            peers,
            target: m.trust.target.clone(),
            status: suspended.map_or_else(
                || m.status.clone(),
                |(name, _)| format!("等待恢复接收 · {name}"),
            ),
            prompt: m
                .pair
                .as_ref()
                .map(|p| p.prompt.clone())
                .unwrap_or_default(),
            token: m.pair.as_ref().map_or(0, |p| p.token),
            pending,
            cancel_token: m.cancel_token,
            progress: suspended.map_or(m.progress, |(_, percent)| percent),
            waiting: m.waiting || suspended.is_some(),
            detail: if let Some((_, percent)) = suspended {
                if percent >= 0 {
                    format!("已保存 {percent}%  ·  对方上线后自动续传")
                } else {
                    "对方上线后自动续传".into()
                }
            } else {
                m.detail.clone()
            },
            texts: m.texts.len(),
            notice: batch.as_ref().unwrap_or(&m.notices).summary(),
            feedback: batch
                .as_ref()
                .map(Notices::local_feedback)
                .unwrap_or_default(),
            auto_hide: batch.as_ref().is_some_and(|n| n.only_sent())
                && pending == 0
                && suspended.is_none()
                && !m.waiting
                && m.progress < 0
                && m.pair.is_none(),
            arrivals: batch.map(Notices::into_arrivals).unwrap_or_default(),
            local: m.local.clone(),
        };
        drop(m);
        view.peers.sort_unstable_by(|a, b| {
            (!a.trusted, !a.online, &a.name, &a.id).cmp(&(!b.trusted, !b.online, &b.name, &b.id))
        });
        view
    }
    pub fn panel(&self, open: bool) {
        self.shared.model.lock().unwrap().open = open;
    }
    pub fn confirm(&self, token: usize, ok: bool) {
        let m = self.shared.model.lock().unwrap();
        if let Some(p) = &m.pair {
            if p.token == token {
                let _ = p.tx.try_send(ok);
            }
        }
    }
    pub fn select(&self, id: &str, forget: bool) -> io::Result<()> {
        self.shared.edit(|t| {
            if !t.known.contains_key(id) {
                return Err(err("设备尚未配对"));
            }
            if forget {
                t.known.remove(id);
                if t.target == id {
                    t.target.clear()
                }
            } else {
                t.target = id.to_owned()
            }
            Ok(())
        })?;
        if forget {
            if let Err(e) = self.interrupt(Scope::Peer(id)) {
                self.shared
                    .message("已解除配对，清除任务失败".into(), Notice::Status);
                return Err(e);
            }
        }
        self.shared.message(
            if forget {
                "已解除配对"
            } else {
                "已切换默认设备"
            }
            .into(),
            Notice::Status,
        );
        Ok(())
    }
    pub fn pair(&self, id: &str) -> io::Result<()> {
        self.enqueue(Some(id), None)
    }
    pub fn send(&self, body: Payload) -> io::Result<()> {
        self.enqueue(None, Some(body))
    }
    fn enqueue(&self, which: Option<&str>, body: Option<Payload>) -> io::Result<()> {
        let mut m = self.shared.model.lock().unwrap();
        let id = which.unwrap_or(&m.trust.target).to_owned();
        if id.is_empty() {
            return Err(err("请先选择并配对设备"));
        }
        let peer = m
            .peers
            .get(&id)
            .ok_or_else(|| err("目标设备离线，未发送"))?
            .clone();
        let bytes = match &body {
            Some(Payload::Text(s)) if s.is_empty() || s.len() > MAX_TEXT || s.contains('\0') => {
                return Err(err("文本为空或超过 4 MB"))
            }
            Some(Payload::Text(s)) => s.len(),
            Some(Payload::Image(v) | Payload::Bitmap(v, _))
                if v.is_empty() || v.len() > MAX_IMAGE =>
            {
                return Err(err("图片为空或超过 128 MB"))
            }
            Some(Payload::Image(v) | Payload::Bitmap(v, _)) => v.len(),
            Some(Payload::Paths(v)) if v.is_empty() || v.len() > 10000 => {
                return Err(err("请选择 1 到 10000 个项目"))
            }
            Some(Payload::Paths(v)) => v.iter().map(|p| p.as_os_str().len()).sum(),
            None => 0,
        };
        if body.is_some() && !m.trust.known.contains_key(&id) {
            return Err(err("请先配对"));
        }
        if body.is_some() && m.pair.is_some() {
            return Err(err("请先完成设备配对"));
        }
        if m.buffered + bytes > MAX_IMAGE
            || m.outgoing.len() >= 82
            || self.shared.stop.load(SeqCst)
            || self.shared.disabled.load(SeqCst)
        {
            return Err(err("发送队列已满"));
        }
        let job = Job {
            cancelled: m.send_flag(&id),
            id,
            peer,
            body,
            bytes,
        };
        let queue = if matches!(job.body, Some(Payload::Text(_))) {
            &self.text_tx
        } else {
            &self.tx
        };
        if queue.try_send(job).is_err() {
            m.outgoing.pop();
            return Err(err("快传不可用或队列已满"));
        }
        m.preparing += 1;
        m.cancel_token += 1;
        m.buffered += bytes;
        if m.pending() == 1 {
            m.status = "正在连接…".into();
            m.progress = -1;
            m.waiting = false;
        }
        drop(m);
        (self.shared.notify)();
        Ok(())
    }
    pub fn cancel(&self) {
        self.cancel_current(None);
    }
    /// Only act on the group of sends or reception shown in the native UI.
    pub fn cancel_at(&self, token: usize) {
        self.cancel_current(Some(token));
    }
    fn cancel_current(&self, token: Option<usize>) {
        let mut m = self.shared.model.lock().unwrap();
        if token.is_some_and(|token| token != m.cancel_token) {
            return;
        }
        if m.pending() == 0 {
            // A live progress update can hide the cancel button without
            // changing the suspended queue or its token.
            if token.is_some() && !m.waiting && m.progress >= 0 {
                return;
            }
            if let Some((key, _)) = m.suspended.pop() {
                m.cancel_token += 1;
                m.book.cancel(&key, true);
                drop(m);
                if let Some(vault) = self.shared.vault.get() {
                    if let Err(e) = vault.cancel(&key, &self.shared.inbox) {
                        self.shared
                            .message(format!("取消失败 · {e}"), Notice::Message);
                        return;
                    }
                }
                self.shared.message("已取消接收".into(), Notice::Status);
                return;
            }
            return;
        }
        drop(m);
        match self.interrupt(Scope::Outgoing) {
            Ok(()) => self.shared.message("已取消发送".into(), Notice::Status),
            Err(e) => self
                .shared
                .message(format!("清除任务失败 · {e}"), Notice::Message),
        }
    }
    pub fn disable(&self) {
        self.shared.disabled.store(true, SeqCst);
        self.shared.shutdown();
        if let Some(vault) = self.shared.vault.get() {
            if let Err(e) = vault.purge(Scope::All, &self.shared.inbox) {
                self.shared
                    .message(format!("清除任务失败 · {e}"), Notice::Message);
                return;
            }
        }
        self.shared.message("已停用快传".into(), Notice::Status);
    }
    fn interrupt(&self, scope: Scope<'_>) -> io::Result<()> {
        self.shared.disconnect(scope);
        if let Some(vault) = self.shared.vault.get() {
            vault.purge(scope, &self.shared.inbox)?;
        }
        Ok(())
    }
}
impl Drop for Hub {
    fn drop(&mut self) {
        // A normal application exit suspends transfers. Explicit cancel/disable
        // invalidates the affected jobs and removes their durable records.
        self.shared.shutdown();
        let m = self.shared.model.lock().unwrap();
        let _drained = self
            .shared
            .changed
            .wait_timeout_while(m, Duration::from_secs(5), |m| {
                m.preparing != 0 || !m.active.is_empty()
            })
            .unwrap();
    }
}

impl Shared {
    fn shutdown(&self) {
        if self.stop.swap(true, SeqCst) {
            return;
        }
        self.disconnect(Scope::All);
        let port = self.model.lock().unwrap().port;
        if port != 0 {
            // Wake a blocking accept even when the caller retains its handle.
            let _ = TcpStream::connect_timeout(
                &([127, 0, 0, 1], port).into(),
                Duration::from_millis(100),
            );
        }
    }
    fn disconnect(&self, scope: Scope<'_>) {
        let mut m = self.model.lock().unwrap();
        let cancel = self.disabled.load(SeqCst) || !self.stop.load(SeqCst);
        if cancel {
            m.cancel_token += 1;
            for (pin, flag) in &m.outgoing {
                if scope.outgoing(pin) {
                    flag.store(true, SeqCst);
                }
            }
            m.suspended.retain(|(key, _)| !scope.incoming(&key.0));
            m.texts.retain(|(key, _)| !scope.incoming(&key.0));
            if m.auto_copy_from
                .as_ref()
                .is_some_and(|(key, _)| scope.incoming(&key.0))
            {
                m.auto_copy_from = None
            }
        }
        m.book.disconnect(scope, cancel);
        if let Some(p) = m.pair.as_ref().filter(|p| scope.outgoing(&p.pin)) {
            let _ = p.tx.try_send(false);
        }
        for (outgoing, s) in m.active.values() {
            if matches!(scope, Scope::All)
                || outgoing.as_ref().is_some_and(|pin| scope.outgoing(pin))
            {
                let _ = s.shutdown(Shutdown::Both);
            }
        }
        self.changed.notify_all();
    }
    fn message(&self, msg: String, notice: Notice) {
        let mut m = self.model.lock().unwrap();
        m.notices.push(notice, &msg);
        m.status = msg;
        m.waiting = false;
        m.progress = -1;
        drop(m);
        (self.notify)();
    }
    fn edit(&self, update: impl FnOnce(&mut Trust) -> io::Result<()>) -> io::Result<()> {
        let mut m = self.model.lock().unwrap();
        let mut trust = m.trust.clone();
        update(&mut trust)?;
        let mut file = tempfile::NamedTempFile::new_in(&self.dir)?;
        serde_json::to_writer(&mut file, &trust)?;
        file.persist(self.dir.join("devices.json"))?;
        m.trust = trust;
        Ok(())
    }
    fn serve(self: &Arc<Self>, queues: [mpsc::Receiver<Job>; 2]) -> io::Result<()> {
        fs::create_dir_all(&self.dir)?;
        let identity = Arc::new(if cfg!(test) {
            let path = self.dir.join("fixture-identity.json");
            if path.try_exists()? {
                serde_json::from_slice(&fs::read(path)?)?
            } else {
                let id = Identity::generate()?;
                fs::write(path, serde_json::to_vec(&id)?)?;
                id
            }
        } else {
            Identity::load(&self.dir)?
        });
        let id = identity.id();
        let name = if cfg!(test) {
            "Local fixture".into()
        } else {
            clean(&hostname::get()?.to_string_lossy())
        };
        let file = self.dir.join("devices.json");
        let trust = if file.try_exists()? {
            serde_json::from_slice(&fs::read(file)?)?
        } else {
            Trust::default()
        };
        let vault = Vault::new(&self.dir, &identity)?;
        let restored = vault.queue(&trust, &self.inbox)?;
        self.vault.set(vault).map_err(|_| err("快传已启动"))?;
        if self.disabled.load(SeqCst) {
            self.vault.get().unwrap().purge(Scope::All, &self.inbox)?;
            return Ok(());
        }
        if self.stop.load(SeqCst) {
            return Ok(());
        }
        let listener = TcpListener::bind((if cfg!(test) { "127.0.0.1" } else { "0.0.0.0" }, 0))?;
        let port = listener.local_addr()?.port();
        let mdns = ServiceDaemon::new().map_err(io::Error::other)?;
        if cfg!(test) {
            mdns.disable_interface(mdns_sd::IfKind::All)
                .map_err(io::Error::other)?;
            mdns.enable_interface(mdns_sd::IfKind::LoopbackV4)
                .map_err(io::Error::other)?;
        } else {
            mdns.disable_interface(vec![mdns_sd::IfKind::IPv6, mdns_sd::IfKind::LoopbackV4])
                .map_err(io::Error::other)?;
        }
        let short = &id[..16];
        let service = ServiceInfo::new(
            SERVICE,
            short,
            &format!("luma-{short}.local."),
            "",
            port,
            &[("id", id.as_str()), ("name", name.as_str()), ("pair", "2")][..],
        )
        .map_err(io::Error::other)?
        .enable_addr_auto();
        let fullname = service.get_fullname().to_owned();
        let events = mdns.browse(SERVICE).map_err(io::Error::other)?;
        mdns.register(service).map_err(io::Error::other)?;
        let mut lanes = [Vec::new(), Vec::new()];
        let recovering = !restored.jobs.is_empty();
        {
            let mut m = self.model.lock().unwrap();
            // A disable or orderly close may have overtaken discovery setup.
            if self.stop.load(SeqCst) || self.disabled.load(SeqCst) {
                drop(m);
                let _ = mdns.unregister(&fullname);
                let _ = mdns.shutdown();
                return Ok(());
            }
            m.cancel_token += 1;
            for ticket in restored.jobs {
                let flag = m.send_flag(&ticket.pin);
                lanes[ticket.text as usize].push((ticket, flag));
            }
            m.texts = restored.texts;
            m.suspended = restored.suspended;
            m.trust = trust;
            m.port = port;
            m.local = name;
        }
        self.message(
            if recovering {
                "正在恢复上次传输…"
            } else {
                "等待附近设备…"
            }
            .into(),
            Notice::Status,
        );
        let s = self.clone();
        thread::spawn(move || {
            while let Ok(event) = events.recv() {
                if s.stop.load(SeqCst) {
                    break;
                }
                let mut m = s.model.lock().unwrap();
                match event {
                    ServiceEvent::ServiceResolved(info) => {
                        let Some(key) = info.get_property_val_str("id") else {
                            continue;
                        };
                        if key == id
                            || key.len() != 64
                            || !key.bytes().all(|c| c.is_ascii_hexdigit())
                            || (!m.peers.contains_key(key) && m.peers.len() >= 128)
                        {
                            continue;
                        }
                        let addrs: Vec<_> = info
                            .get_addresses_v4()
                            .into_iter()
                            .filter(|a| lan(*a))
                            .map(|a| SocketAddr::from((a, info.get_port())))
                            .collect();
                        if addrs.is_empty() {
                            continue;
                        }
                        m.peers.insert(
                            key.to_owned(),
                            Endpoint {
                                name: clean(info.get_property_val_str("name").unwrap_or("Luma")),
                                addrs,
                                service: info.get_fullname().into(),
                                pair_ready: info.get_property_val_str("pair") == Some("2"),
                            },
                        );
                        if m.status == "等待附近设备…" {
                            m.status = "局域网加密直传".into()
                        }
                    }
                    ServiceEvent::ServiceRemoved(_, name) => {
                        m.peers.retain(|_, p| p.service != name)
                    }
                    _ => continue,
                }
                drop(m);
                s.changed.notify_all();
                (s.notify)();
            }
        });
        // Keep short clipboard messages responsive while a large folder is streaming.
        for (rx, jobs) in queues.into_iter().zip(lanes) {
            self.start_queue(identity.clone(), rx, jobs);
        }
        let count = Arc::new(AtomicUsize::new(0));
        while !self.stop.load(SeqCst) {
            let (tcp, addr) = listener.accept()?;
            if self.stop.load(SeqCst) {
                break;
            }
            if !matches!(addr.ip(),std::net::IpAddr::V4(a) if lan(a)) || count.load(SeqCst) >= 12 {
                continue;
            }
            count.fetch_add(1, SeqCst);
            let c = count.clone();
            let s = self.clone();
            let keys = identity.clone();
            thread::spawn(move || {
                let _ = s.incoming(&keys, tcp);
                c.fetch_sub(1, SeqCst);
            });
        }
        let _ = mdns.unregister(&fullname);
        let _ = mdns.shutdown();
        self.model.lock().unwrap().port = 0;
        Ok(())
    }
    fn start_queue(
        self: &Arc<Self>,
        keys: Arc<Identity>,
        rx: mpsc::Receiver<Job>,
        restored: Vec<(Ticket, Arc<AtomicBool>)>,
    ) {
        let (ready, worker) = mpsc::channel();
        for (ticket, cancelled) in restored {
            let job = Job {
                id: ticket.pin.clone(),
                peer: Endpoint {
                    name: String::new(),
                    addrs: vec![],
                    service: String::new(),
                    pair_ready: true,
                },
                body: None,
                cancelled,
                bytes: 0,
            };
            let _ = ready.send((job, Some(ticket)));
        }
        // Serialize queued requests on the background lane even while an
        // earlier transfer is offline. Quit drains preparation, not the network.
        let s = self.clone();
        thread::spawn(move || {
            let vault = s.vault.get().unwrap();
            while let Ok(mut job) = rx.recv() {
                let result = job
                    .body
                    .take()
                    .map(|body| vault.prepare(&job.id, body, &job.cancelled))
                    .transpose();
                let mut m = s.model.lock().unwrap();
                m.preparing -= 1;
                s.changed.notify_all();
                match result {
                    Ok(ticket) => {
                        let _ = ready.send((job, ticket));
                    }
                    Err(e) => {
                        m.finish_job(&job.cancelled, job.bytes);
                        drop(m);
                        if !s.stop.load(SeqCst) && !job.cancelled.load(SeqCst) {
                            s.message(format!("未完成 · {e}"), Notice::Message);
                        }
                    }
                }
            }
        });
        let s = self.clone();
        thread::spawn(move || {
            let vault = s.vault.get().unwrap();
            while let Ok((job, ticket)) = worker.recv() {
                if s.stop.load(SeqCst) {
                    break;
                }
                let bytes = job.bytes;
                let cancelled = job.cancelled.clone();
                let result = if cancelled.load(SeqCst) {
                    Err(err("已取消"))
                } else if let Some(t) = &ticket {
                    vault
                        .load(t)
                        .and_then(|plan| s.send_stream(&keys, &job, Some(t), plan))
                } else {
                    s.outgoing(&keys, job)
                };
                if s.stop.load(SeqCst) {
                    break;
                }
                if let Some(t) = &ticket {
                    vault.remove(t)
                }
                s.model.lock().unwrap().finish_job(&cancelled, bytes);
                if cancelled.load(SeqCst) {
                    (s.notify)();
                } else {
                    match result {
                        Ok(name) if ticket.is_some() => {
                            s.message(format!("已送达 {name}"), Notice::Sent)
                        }
                        Ok(name) => s.message(format!("已配对 {name}"), Notice::Message),
                        Err(e) => s.message(format!("未完成 · {e}"), Notice::Message),
                    }
                }
            }
        });
    }
    fn track<T>(
        &self,
        tcp: TcpStream,
        outgoing: Option<String>,
        op: impl FnOnce(TcpStream) -> io::Result<T>,
    ) -> io::Result<T> {
        let n = self.serial.fetch_add(1, SeqCst);
        self.model
            .lock()
            .unwrap()
            .active
            .insert(n, (outgoing, tcp.try_clone()?));
        let result = if self.stop.load(SeqCst) {
            Err(err("已暂停"))
        } else {
            op(tcp)
        };
        self.model.lock().unwrap().active.remove(&n);
        self.changed.notify_all();
        result
    }
    fn pairing(
        &self,
        session: &mut Session,
        name: String,
        ordered: Option<(&Identity, &TcpStream)>,
    ) -> io::Result<()> {
        // Reserve the two prompts in the same device order on both connections.
        // The first device selects one stream. The second waits for that choice
        // before competing for its own slot. Ready is never user consent.
        let wait_ready = |wire: &mut dyn Read| -> io::Result<()> {
            let mut response = [0];
            wire.read_exact(&mut response)
                .map_err(|_| err("配对请求已结束"))?;
            if response != *b"Y" {
                return Err(err("对方未准备好配对"));
            }
            Ok(())
        };
        let mut first = false;
        if let Some((keys, socket)) = ordered {
            socket.set_read_timeout(Some(Duration::from_secs(10)))?;
            let local = keys.id();
            if local == session.pin {
                return Err(err("请勿与本机配对"));
            }
            first = local < session.pin;
            if !first {
                wait_ready(&mut *session.wire)?;
            }
        }
        let _slot = self.pair_slot.try_lock().map_err(|_| err("已有配对请求"))?;
        if !self.model.lock().unwrap().open {
            return Err(err("请在两端打开快传面板"));
        }
        if let Some((_, socket)) = ordered {
            session.wire.write_all(b"Y")?;
            session.wire.flush()?;
            if first {
                wait_ready(&mut *session.wire)?;
            }
            socket.set_read_timeout(Some(Duration::from_secs(75)))?;
        }
        let token = self.serial.fetch_add(1, SeqCst);
        let (tx, rx) = mpsc::sync_channel(1);
        {
            let mut m = self.model.lock().unwrap();
            if self.stop.load(SeqCst) || !m.open || m.pair.is_some() {
                return Err(err("请在两端打开快传面板"));
            }
            m.pair = Some(Pair {
                pin: session.pin.clone(),
                token,
                prompt: format!("{} · {}", name, session.code),
                tx,
            });
        }
        (self.notify)();
        let ok = rx.recv_timeout(Duration::from_secs(60)).unwrap_or(false);
        self.model.lock().unwrap().pair = None;
        (self.notify)();
        session.wire.write_all(&[ok as u8])?;
        session.wire.flush()?;
        if !ok {
            return Err(err("已拒绝或配对超时"));
        }
        ack(&mut *session.wire)?;
        self.edit(|t| {
            t.known.insert(session.pin.clone(), name);
            if t.target.is_empty() {
                t.target = session.pin.clone()
            }
            Ok(())
        })
    }
    fn outgoing(&self, keys: &Identity, mut job: Job) -> io::Result<String> {
        if let Some(body) = job.body.take() {
            return self.send_stream(keys, &job, None, Plan::prepare(body, || Ok(()))?);
        }
        if job.cancelled.load(SeqCst) {
            return Err(err("已取消"));
        }
        let tcp = job
            .peer
            .addrs
            .iter()
            .take(6)
            .find_map(|a| TcpStream::connect_timeout(a, Duration::from_secs(2)).ok())
            .ok_or_else(|| err("连接失败，请检查局域网权限和防火墙"))?;
        self.track(tcp, Some(job.id.clone()), |tcp| {
            let socket = tcp.try_clone()?;
            let mut session = keys.connect(tcp, true)?;
            if session.pin != job.id || job.cancelled.load(SeqCst) {
                return Err(err("身份变化或任务已取消"));
            }
            let w = &mut *session.wire;
            // Older peers only understand the original P request.
            w.write_all(if job.peer.pair_ready { b"Q" } else { b"P" })?;
            let local = self.model.lock().unwrap().local.clone();
            write_frame(w, local.as_bytes())?;
            w.flush()?;
            self.pairing(
                &mut session,
                job.peer.name.clone(),
                job.peer.pair_ready.then_some((keys, &socket)),
            )?;
            Ok(job.peer.name)
        })
    }
    fn incoming(&self, keys: &Identity, tcp: TcpStream) -> io::Result<()> {
        self.track(tcp, None, |tcp| {
            let socket = tcp.try_clone()?;
            let mut session = keys.connect(tcp, false)?;
            socket.set_read_timeout(Some(Duration::from_secs(15)))?;
            let w = &mut *session.wire;
            let mut op = [0];
            w.read_exact(&mut op)?;
            if matches!(op[0], b'P' | b'Q') {
                socket.set_read_timeout(Some(Duration::from_secs(75)))?;
                let name = clean(&String::from_utf8_lossy(&read_frame(w, 256)?));
                self.pairing(
                    &mut session,
                    name.clone(),
                    (op[0] == b'Q').then_some((keys, &socket)),
                )?;
                self.message(format!("已配对 {name}"), Notice::Message);
                return Ok(());
            }
            if !matches!(op[0], b'R' | b'r' | b'X') {
                return Err(err("传输协议版本不兼容"));
            }
            self.receive_stream(session, op[0], socket)
        })
    }
}
fn ack(r: &mut dyn Read) -> io::Result<()> {
    let mut b = [0];
    r.read_exact(&mut b)
        .map_err(|_| err("对方未确认，请检查配对状态或重新配对"))?;
    if b == [1] {
        Ok(())
    } else {
        Err(err("对方拒绝了请求"))
    }
}
#[cfg(test)]
mod tests;
