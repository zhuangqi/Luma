//! Local-only transfer engine shared by the two native hosts.
//! Discovery is an address book, never an authority for a trusted identity.
mod files;
mod journal;
use journal::{Record, Ticket, Vault};
mod resume;
mod tls;
use files::*;
pub use files::{Payload, MAX_IMAGE, MAX_TEXT};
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
    pub progress: i32,
    pub waiting: bool,
    pub detail: String,
    pub texts: usize,
    pub notice: String,
    pub local: String,
}
struct Pair {
    token: usize,
    prompt: String,
    tx: mpsc::SyncSender<bool>,
}
#[derive(Default)]
struct Model {
    book: resume::Book,
    #[cfg(test)]
    resumed_at: u64,
    paused: Option<resume::Key>,
    waiting: bool,
    trust: Trust,
    peers: HashMap<String, Endpoint>,
    status: String,
    pair: Option<Pair>,
    pending: usize,
    buffered: usize,
    preparing: usize,
    accepting: usize,
    suspended: Vec<(resume::Key, i32)>,
    progress: i32,
    detail: String,
    texts: VecDeque<(Option<resume::Key>, String)>,
    notice: String,
    local: String,
    open: bool,
    port: u16,
    active: HashMap<usize, (bool, TcpStream)>,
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
    epoch: AtomicUsize,
    serial: AtomicUsize,
    pair_slot: Mutex<()>,
}
struct Job {
    id: String,
    peer: Endpoint,
    body: Option<Payload>,
    epoch: usize,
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
            epoch: AtomicUsize::new(0),
            serial: AtomicUsize::new(1),
            pair_slot: Mutex::new(()),
        });
        let core = shared.clone();
        thread::spawn(move || {
            if let Err(e) = core.serve([rx, text_rx]) {
                core.message(format!("快传启动失败 · {e}"), true)
            }
        });
        Self {
            shared,
            tx,
            text_tx,
        }
    }
    pub fn view(&self) -> View {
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
        peers.sort_by_key(|p| (!p.trusted, !p.online, p.name.clone(), p.id.clone()));
        let suspended = if m.pending == 0 && m.progress < 0 && !m.waiting {
            m.suspended
                .last()
                .and_then(|(key, percent)| m.trust.known.get(&key.0).map(|name| (name, *percent)))
        } else {
            None
        };
        View {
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
            pending: m.pending,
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
            notice: m.notice.clone(),
            local: m.local.clone(),
        }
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
    pub fn notice(&self) -> String {
        std::mem::take(&mut self.shared.model.lock().unwrap().notice)
    }
    pub fn text(&self) -> Option<String> {
        self.shared
            .model
            .lock()
            .unwrap()
            .texts
            .front()
            .map(|(_, text)| text.clone())
    }
    pub fn copied(&self) {
        let copied = self.shared.model.lock().unwrap().texts.pop_front();
        if let (Some((Some(key), _)), Some(vault)) = (copied, self.shared.vault.get()) {
            if let Err(e) = vault.put(&key, Record::Closed(resume::DONE)) {
                self.shared
                    .message(format!("已复制，未能清除本地记录 · {e}"), true);
                return;
            }
        }
        self.shared.message("已复制收到的文本".into(), false)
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
            self.interrupt(true)
        }
        self.shared.message(
            if forget {
                "已解除配对"
            } else {
                "已切换默认设备"
            }
            .into(),
            false,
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
        if m.buffered + bytes > MAX_IMAGE
            || m.pending >= 82
            || self.shared.stop.load(SeqCst)
            || self.shared.disabled.load(SeqCst)
        {
            return Err(err("发送队列已满"));
        }
        let job = Job {
            id,
            peer,
            body,
            epoch: self.shared.epoch.load(SeqCst),
            bytes,
        };
        let queue = if matches!(job.body, Some(Payload::Text(_))) {
            &self.text_tx
        } else {
            &self.tx
        };
        queue
            .try_send(job)
            .map_err(|_| err("快传不可用或队列已满"))?;
        m.preparing += 1;
        m.pending += 1;
        m.buffered += bytes;
        if m.pending == 1 {
            m.status = "正在连接…".into();
            m.progress = -1;
        }
        drop(m);
        (self.shared.notify)();
        Ok(())
    }
    pub fn cancel(&self) {
        let mut m = self.shared.model.lock().unwrap();
        if m.pending == 0 {
            let key = if m.waiting {
                m.paused.take()
            } else {
                m.suspended.pop().map(|(key, _)| key)
            };
            if let Some(key) = key {
                m.book.cancel(&key);
                drop(m);
                if let Some(vault) = self.shared.vault.get() {
                    if let Err(e) = vault.cancel(&key, &self.shared.inbox) {
                        self.shared.message(format!("取消失败 · {e}"), true);
                        return;
                    }
                }
                self.shared.message("已取消接收".into(), false);
                return;
            }
        }
        drop(m);
        self.interrupt(false)
    }
    pub fn disable(&self) {
        self.shared.disabled.store(true, SeqCst);
        self.interrupt(true)
    }
    fn interrupt(&self, all: bool) {
        self.shared.epoch.fetch_add(1, SeqCst);
        self.shared.disconnect(all);
        if let Some(vault) = self.shared.vault.get() {
            if let Err(e) = vault.purge(all, &self.shared.inbox) {
                self.shared.message(format!("清除任务失败 · {e}"), true);
            }
        }
    }
}
impl Drop for Hub {
    fn drop(&mut self) {
        // A normal application exit suspends transfers. Explicit cancel/disable
        // invalidates the epoch and removes the durable queue instead.
        self.shared.stop.store(true, SeqCst);
        self.shared.disconnect(true);
        let port = self.shared.model.lock().unwrap().port;
        if port != 0 {
            let _ = TcpStream::connect_timeout(
                &([127, 0, 0, 1], port).into(),
                Duration::from_millis(100),
            );
        }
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
    fn disconnect(&self, all: bool) {
        let mut m = self.model.lock().unwrap();
        self.changed.notify_all();
        if all {
            m.book.clear(!self.stop.load(SeqCst));
            m.suspended.clear();
            if self.disabled.load(SeqCst) {
                m.texts.clear()
            }
        }
        if let Some(p) = &m.pair {
            let _ = p.tx.try_send(false);
        }
        for (outgoing, s) in m.active.values() {
            if *outgoing || all {
                let _ = s.shutdown(Shutdown::Both);
            }
        }
    }
    fn message(&self, msg: String, notice: bool) {
        let mut m = self.model.lock().unwrap();
        m.status = msg.clone();
        m.waiting = false;
        m.progress = -1;
        if notice {
            m.notice = msg
        }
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
            self.vault.get().unwrap().purge(true, &self.inbox)?;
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
        {
            let mut m = self.model.lock().unwrap();
            m.pending = restored.jobs.len();
            m.texts = restored.texts;
            m.suspended = restored.suspended;
            m.trust = trust;
            m.port = port;
            m.local = name;
        }
        self.message(
            if restored.jobs.is_empty() {
                "等待附近设备…"
            } else {
                "正在恢复上次传输…"
            }
            .into(),
            false,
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
        for (lane, rx) in queues.into_iter().enumerate() {
            self.start_queue(
                identity.clone(),
                rx,
                restored.jobs.iter().filter(|t| t.text == (lane == 1)),
            );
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
        Ok(())
    }
    fn start_queue<'a>(
        self: &Arc<Self>,
        keys: Arc<Identity>,
        rx: mpsc::Receiver<Job>,
        restored: impl Iterator<Item = &'a Ticket>,
    ) {
        let (ready, worker) = mpsc::channel();
        for ticket in restored {
            let job = Job {
                id: ticket.pin.clone(),
                peer: Endpoint {
                    name: String::new(),
                    addrs: vec![],
                    service: String::new(),
                    pair_ready: true,
                },
                body: None,
                epoch: 0,
                bytes: 0,
            };
            let _ = ready.send((job, Some(ticket.clone())));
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
                    .map(|body| vault.prepare(&job.id, body, job.epoch, &s))
                    .transpose();
                let mut m = s.model.lock().unwrap();
                m.preparing -= 1;
                s.changed.notify_all();
                match result {
                    Ok(ticket) => {
                        let _ = ready.send((job, ticket));
                    }
                    Err(e) => {
                        m.pending -= 1;
                        m.buffered -= job.bytes;
                        drop(m);
                        if !s.stop.load(SeqCst) {
                            s.message(format!("未完成 · {e}"), true);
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
                let epoch = job.epoch;
                let result = if let Some(t) = &ticket {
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
                {
                    let mut m = s.model.lock().unwrap();
                    m.pending -= 1;
                    m.buffered -= bytes;
                }
                if epoch != s.epoch.load(SeqCst) {
                    s.message("已取消".into(), false)
                } else {
                    match result {
                        Ok(name) => s.message(
                            format!(
                                "{} {name}",
                                if ticket.is_none() {
                                    "已配对"
                                } else {
                                    "已送达"
                                }
                            ),
                            true,
                        ),
                        Err(e) => s.message(format!("未完成 · {e}"), true),
                    }
                }
            }
        });
    }
    fn track<T>(
        &self,
        tcp: TcpStream,
        outgoing: bool,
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
            if !m.open || m.pair.is_some() {
                return Err(err("请在两端打开快传面板"));
            }
            m.pair = Some(Pair {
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
    fn progress(
        &self,
        epoch: Option<usize>,
        prefix: &str,
        name: &str,
        n: u64,
        total: u64,
        rate: f64,
    ) -> io::Result<()> {
        if self.stop.load(SeqCst) || epoch.is_some_and(|v| v != self.epoch.load(SeqCst)) {
            return Err(err("已取消"));
        }
        let mut m = self.model.lock().unwrap();
        m.progress = if total == 0 {
            -1
        } else {
            ((n as u128 * 100) / total as u128) as i32
        };
        m.detail = if rate > 0.0 {
            format!(
                "{}%  ·  {:.1} MB/s  ·  {:.1} MB",
                m.progress,
                rate,
                total as f64 / 1e6
            )
        } else {
            format!("{}%  ·  {:.1} MB", m.progress, total as f64 / 1e6)
        };
        m.waiting = false;
        m.status = format!("{prefix} · {name}");
        drop(m);
        (self.notify)();
        Ok(())
    }
    fn outgoing(&self, keys: &Identity, mut job: Job) -> io::Result<String> {
        if let Some(body) = job.body.take() {
            return self.send_stream(keys, &job, None, Plan::prepare(body, || Ok(()))?);
        }
        if job.epoch != self.epoch.load(SeqCst) {
            return Err(err("已取消"));
        }
        let tcp = job
            .peer
            .addrs
            .iter()
            .take(6)
            .find_map(|a| TcpStream::connect_timeout(a, Duration::from_secs(2)).ok())
            .ok_or_else(|| err("连接失败，请检查局域网权限和防火墙"))?;
        self.track(tcp, true, |tcp| {
            let socket = tcp.try_clone()?;
            let mut session = keys.connect(tcp, true)?;
            if session.pin != job.id || job.epoch != self.epoch.load(SeqCst) {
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
        self.track(tcp, false, |tcp| {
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
                self.message(format!("已配对 {name}"), true);
                return Ok(());
            }
            if !matches!(op[0], b'R' | b'r' | b'X') {
                return Err(err("传输协议版本不兼容"));
            }
            self.receive_stream(session, op[0], socket)
        })
    }
    fn deliver(&self, name: &str, w: &mut impl InboxStream) -> io::Result<()> {
        let result = Pump::new(&mut |file, n, total, rate| {
            self.progress(None, &format!("来自 {name}"), file, n, total, rate)
        })
        .receive(w, &self.inbox);
        let receipt = result?;
        let msg = if let Some(text) = receipt.text {
            let mut m = self.model.lock().unwrap();
            if m.texts.len() + m.accepting >= 16 {
                drop(m);
                self.message("请先复制收到的文本，收件箱已满".into(), true);
                return Err(err("文本队列已满"));
            }
            m.accepting += 1;
            drop(m);
            let saved = w.accept_text(&text);
            let mut m = self.model.lock().unwrap();
            m.accepting -= 1;
            m.texts.push_back((saved?, text));
            format!("收到 {name} 的文本，打开快传复制")
        } else if receipt.items == 1 {
            format!("已收到 · {}", receipt.first)
        } else {
            format!("已收到 {} 个项目 · {name}", receipt.items)
        };
        self.message(msg, true);
        Ok(())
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
