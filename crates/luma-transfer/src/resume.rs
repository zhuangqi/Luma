//! Resumption below the file codec. Each side keeps its current Pump alive:
//! no folder walk, file reopening or BLAKE3 prefix rescan on reconnection.
//! Offsets include framing. Only bytes returned to the reader count, never
//! ciphertext or TLS read-ahead. A bounded sliding window avoids a RTT per block.
use super::*;
use std::cell::Cell;
use tls::Channel;

type Wire = Box<dyn Channel>;
type Token = [u8; 16];
pub(super) type Key = (String, Token);
const STEP: u64 = 2 * 1024 * 1024;
const WINDOW: usize = 8 * 1024 * 1024;
pub(super) const DONE: u64 = u64::MAX;
pub(super) const FAILED: u64 = DONE - 1;
const LOST: u64 = DONE - 2;
const LEASE: Duration = Duration::from_secs(if cfg!(test) { 12 } else { journal::RETAIN });
const MAX_LIVE: usize = 6;

fn reply(w: &mut dyn Channel, n: u64) -> io::Result<()> {
    w.write_all(&n.to_be_bytes())?;
    w.flush()
}
fn offset(w: &mut dyn Channel) -> io::Result<u64> {
    let mut data = [0; 8];
    w.read_exact(&mut data)?;
    match u64::from_be_bytes(data) {
        FAILED => Err(err("对方拒绝接收或保存失败")),
        LOST => Err(err("接收端已丢失断点，请重新发送")),
        n => Ok(n),
    }
}
fn transient(e: &io::Error) -> bool {
    use io::ErrorKind::*;
    matches!(
        e.kind(),
        UnexpectedEof
            | WriteZero
            | TimedOut
            | WouldBlock
            | NotConnected
            | BrokenPipe
            | ConnectionReset
            | ConnectionAborted
            | ConnectionRefused
            | HostUnreachable
            | NetworkUnreachable
            | NetworkDown
            | AddrNotAvailable
            | Interrupted
    )
}

// A new TLS connection is accepted by the listener, then handed to the one
// parser that owns this (authenticated certificate, random transfer ID).
enum Slot {
    Live {
        socket: TcpStream,
        tx: mpsc::SyncSender<Wire>,
        cancelled: Arc<AtomicBool>,
    },
    Closed {
        when: Instant,
        result: u64,
    },
}
#[derive(Default)]
pub(super) struct Book(HashMap<Key, Slot>);
impl Book {
    pub fn cancel(&mut self, key: &Key, suspended: bool) -> bool {
        match self.0.get(key) {
            Some(Slot::Live {
                socket, cancelled, ..
            }) => {
                cancelled.store(true, SeqCst);
                let _ = socket.shutdown(Shutdown::Both);
            }
            // A restored checkpoint has no live parser yet. Reserve the
            // refusal before unlocking to update its on-disk record.
            None if suspended => self.prune(),
            _ => return false,
        }
        self.0.insert(
            key.clone(),
            Slot::Closed {
                when: Instant::now(),
                result: FAILED,
            },
        );
        true
    }
    pub fn disconnect(&mut self, scope: Scope<'_>, cancel: bool) {
        if matches!(scope, Scope::Outgoing) {
            return;
        }
        self.0.retain(|key, slot| {
            if !scope.incoming(&key.0) {
                return true;
            }
            if let Slot::Live {
                socket, cancelled, ..
            } = slot
            {
                if cancel {
                    cancelled.store(true, SeqCst)
                }
                let _ = socket.shutdown(Shutdown::Both);
            }
            false
        });
    }
    fn prune(&mut self) {
        self.0
            .retain(|_, v| !matches!(v,Slot::Closed{when,..} if when.elapsed()>=LEASE));
        if self.0.len() >= 4096 {
            let oldest = self
                .0
                .iter()
                .filter_map(|(k, v)| match v {
                    Slot::Closed { when, .. } => Some((k.clone(), *when)),
                    _ => None,
                })
                .min_by_key(|(_, time)| *time);
            if let Some((k, _)) = oldest {
                self.0.remove(&k);
            }
        }
    }
}
struct Receiver<'a> {
    shared: &'a Shared,
    key: &'a Key,
    progress: &'a Progress<'a>,
    wire: Wire,
    next: mpsc::Receiver<Wire>,
    pos: u64,
    due: bool,
    staged: Option<PathBuf>,
    checkpoint: Checkpoint,
    saved_text: bool,
    edited_while_paused: bool,
}
impl InboxStream for Receiver<'_> {
    fn initial(&mut self) -> Checkpoint {
        std::mem::take(&mut self.checkpoint)
    }
    fn position(&self) -> u64 {
        self.pos
    }
    fn persist(&mut self, cp: &Checkpoint) -> io::Result<()> {
        if let Some(vault) = self.shared.vault.get() {
            vault.put_active(
                self.key,
                Record::Open(Box::new(cp.clone())),
                self.progress.cancelled,
            )?;
        }
        Ok(())
    }
    fn keep(&self) -> bool {
        !self.edited_while_paused
            && !self.progress.cancelled.load(SeqCst)
            && self.shared.stop.load(SeqCst)
            && self.shared.vault.get().is_some()
    }
    fn stage(&mut self, path: Option<&Path>) {
        self.staged = path.map(Path::to_owned);
    }
}
impl Receiver<'_> {
    fn accept_text(&mut self, text: String) -> io::Result<()> {
        let mut m = self.shared.model.lock().unwrap();
        if m.texts.len() + m.accepting >= 16 {
            return Err(err("请先复制收到的文本，收件箱已满"));
        }
        m.accepting += 1;
        drop(m);
        let saved = self.shared.vault.get().map_or(Ok(()), |vault| {
            vault.put_active(
                self.key,
                Record::Text(text.clone()),
                self.progress.cancelled,
            )
        });
        let mut m = self.shared.model.lock().unwrap();
        m.accepting -= 1;
        saved?;
        if self.progress.cancelled.load(SeqCst) || !m.trust.known.contains_key(&self.key.0) {
            return Err(err("已取消接收"));
        }
        self.saved_text = true;
        m.texts.push_back((self.key.clone(), text));
        m.auto_copy_from = Some((self.key.clone(), self.progress.peer.to_owned()));
        Ok(())
    }
    fn replace(&mut self) -> io::Result<()> {
        if self.shared.stop.load(SeqCst) || self.progress.cancelled.load(SeqCst) {
            return Err(err("已暂停"));
        }
        let checkpoint = self
            .staged
            .as_ref()
            .map(|p| p.symlink_metadata())
            .transpose()?;
        self.progress.waiting(false)?;
        let start = Instant::now();
        loop {
            let next = self
                .next
                .recv_timeout(LEASE.saturating_sub(start.elapsed()));
            // Shutdown also unblocks recv_timeout. Check before committing
            // any newer file metadata in the orderly-quit checkpoint.
            if let (Some(before), Some(path)) = (&checkpoint, &self.staged) {
                if !path
                    .symlink_metadata()
                    .is_ok_and(|after| unchanged(before, &after))
                {
                    self.edited_while_paused = true;
                }
            }
            self.wire = next.map_err(|_| err("接收已取消或等待超时"))?;
            if self.edited_while_paused {
                return Err(err("临时文件已更改，无法续传"));
            }
            if reply(&mut *self.wire, self.pos).is_ok() {
                self.due = false;
                self.progress.resuming()?;
                return Ok(());
            }
        }
    }
    fn acknowledge(&mut self) -> io::Result<()> {
        if self.due {
            if let Err(e) = reply(&mut *self.wire, self.pos) {
                if !transient(&e) {
                    return Err(e);
                }
                self.replace()?;
            }
            self.due = false;
        }
        Ok(())
    }
    fn finish(&mut self, result: u64) -> io::Result<bool> {
        if (self.shared.stop.load(SeqCst) && !self.edited_while_paused)
            || self.progress.cancelled.load(SeqCst)
        {
            return Ok(false);
        }
        if let Some(vault) = self.shared.vault.get() {
            if !self.saved_text {
                if let Err(e) =
                    vault.put_active(self.key, Record::Closed(result), self.progress.cancelled)
                {
                    let mut m = self.shared.model.lock().unwrap();
                    if !self.progress.cancelled.load(SeqCst) {
                        m.book.0.remove(self.key);
                    }
                    return Err(e);
                }
            }
        }
        // Record the final disposition before writing the reply. If that reply
        // disappears, a reconnect gets just the receipt, never a second file.
        {
            let mut m = self.shared.model.lock().unwrap();
            if self.progress.cancelled.load(SeqCst) {
                return Ok(false);
            }
            if let Some(slot) = m.book.0.get_mut(self.key) {
                *slot = Slot::Closed {
                    when: Instant::now(),
                    result,
                };
            }
        }
        let _ = reply(&mut *self.wire, result);
        Ok(true)
    }
}
impl Read for Receiver<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            if self.shared.stop.load(SeqCst) || self.progress.cancelled.load(SeqCst) {
                return Err(err("已暂停"));
            }
            self.acknowledge()?;
            let limit = buf.len().min((STEP - self.pos % STEP) as usize);
            match self.wire.read(&mut buf[..limit]) {
                Err(e) if !transient(&e) => return Err(e),
                Ok(0) | Err(_) => self.replace()?,
                Ok(n) => {
                    self.pos += n as u64;
                    self.due = self.pos % STEP == 0;
                    return Ok(n);
                }
            }
        }
    }
}

// The panel shows the latest event across both lanes and all peers. Capture
// each stream's sample separately so a pause never saves another job's bar.
struct Progress<'a> {
    shared: &'a Shared,
    peer: &'a str,
    incoming: Option<&'a Key>,
    cancelled: &'a AtomicBool,
    percent: Cell<i32>,
}
impl Progress<'_> {
    fn active(&self) -> io::Result<std::sync::MutexGuard<'_, Model>> {
        let m = self.shared.model.lock().unwrap();
        if self.shared.stop.load(SeqCst) || self.cancelled.load(SeqCst) {
            return Err(err("已取消"));
        }
        Ok(m)
    }
    fn direction(&self) -> &'static str {
        if self.incoming.is_some() {
            "来自"
        } else {
            "发往"
        }
    }
    fn report(&self, file: &str, n: u64, total: u64, rate: f64) -> io::Result<()> {
        let mut m = self.active()?;
        let percent = if total == 0 {
            -1
        } else {
            ((n as u128 * 100) / total as u128) as i32
        };
        self.percent.set(percent);
        m.progress = percent;
        m.detail = if percent < 0 {
            String::new()
        } else if rate > 0.0 {
            format!(
                "{percent}%  ·  {rate:.1} MB/s  ·  {:.1} MB",
                total as f64 / 1e6
            )
        } else {
            format!("{percent}%  ·  {:.1} MB", total as f64 / 1e6)
        };
        m.waiting = false;
        m.status = format!("{} {} · {file}", self.direction(), self.peer);
        drop(m);
        (self.shared.notify)();
        Ok(())
    }
    fn waiting(&self, restored: bool) -> io::Result<()> {
        let mut m = self.active()?;
        let progress = self.percent.get();
        if let Some(key) = self.incoming {
            m.remove_suspended(key);
            m.suspended.push((key.clone(), progress));
            m.cancel_token += 1;
        }
        m.progress = progress;
        m.status = if restored {
            format!("等待设备上线 · {}", self.peer)
        } else {
            format!("等待网络恢复 · {} {}", self.direction(), self.peer)
        };
        m.detail = if restored {
            "已保留上次任务  ·  连接后自动续传".into()
        } else if progress >= 0 {
            format!("中断前进度 {progress}%  ·  联网后自动续传")
        } else {
            "联网后自动续传".into()
        };
        if !m.waiting {
            m.wake_discovery();
        }
        m.waiting = true;
        drop(m);
        (self.shared.notify)();
        Ok(())
    }
    fn resuming(&self) -> io::Result<()> {
        let mut m = self.active()?;
        if let Some(key) = self.incoming {
            m.remove_suspended(key);
        }
        m.waiting = false;
        m.progress = self.percent.get();
        m.detail = if m.progress >= 0 {
            format!("{}%", m.progress)
        } else {
            String::new()
        };
        m.status = format!("正在续传 · {} {}", self.direction(), self.peer);
        drop(m);
        (self.shared.notify)();
        Ok(())
    }
}

impl Shared {
    pub(super) fn receive_stream(
        &self,
        mut session: Session,
        op: u8,
        socket: TcpStream,
    ) -> io::Result<()> {
        let mut id = [0; 16];
        session.wire.read_exact(&mut id)?;
        let key = (session.pin, id);
        let mut m = self.model.lock().unwrap();
        if self.stop.load(SeqCst) || self.disabled.load(SeqCst) {
            return Err(err("已暂停"));
        }
        let Some(name) = m.trust.known.get(&key.0).cloned() else {
            drop(m);
            reply(&mut *session.wire, FAILED)?;
            return Err(err("设备未配对"));
        };
        m.book.prune();
        if op == b'X' {
            let suspended = m.remove_suspended(&key);
            let changed = m.book.cancel(&key, suspended) || suspended;
            drop(m);
            if let Some(v) = self.vault.get() {
                if let Err(e) = v.cancel(&key, &self.inbox) {
                    self.message(format!("清除接收任务失败 · {e}"), Notice::Message);
                    return Err(e);
                }
            }
            if changed {
                self.message(format!("{name} 已取消发送"), Notice::Status);
            }
            return Ok(());
        }
        let book = &mut m.book;
        match book.0.get_mut(&key) {
            Some(Slot::Live {
                socket: old, tx, ..
            }) => {
                // If an earlier replacement hasn't been picked up, force the
                // sender to reconnect rather than queueing unlimited sockets.
                if tx.try_send(session.wire).is_ok() {
                    let previous = std::mem::replace(old, socket);
                    let _ = previous.shutdown(Shutdown::Both);
                }
                return Ok(());
            }
            Some(Slot::Closed { result, .. }) => {
                let result = *result;
                drop(m);
                return reply(&mut *session.wire, result);
            }
            None => {}
        }
        if book
            .0
            .values()
            .filter(|v| matches!(v, Slot::Live { .. }))
            .count()
            >= MAX_LIVE
        {
            drop(m);
            return reply(&mut *session.wire, FAILED);
        }
        let (tx, next) = mpsc::sync_channel(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        book.0.insert(
            key.clone(),
            Slot::Live {
                socket,
                tx,
                cancelled: cancelled.clone(),
            },
        );
        m.remove_suspended(&key);
        drop(m);
        // The live slot reserves the transfer while loading its encrypted
        // checkpoint. New sockets can only be handed to this parser.
        let restore = (|| -> io::Result<Record> {
            if let Some(vault) = self.vault.get() {
                if let Some(record) = vault.get(&key)? {
                    return Ok(record);
                }
                if op == b'R' {
                    vault.put_active(&key, Record::Open(Box::default()), &cancelled)?;
                }
            }
            if op == b'R' {
                Ok(Record::Open(Box::default()))
            } else {
                Ok(Record::Closed(LOST))
            }
        })();
        let mut receipt = |code| {
            self.model.lock().unwrap().book.0.remove(&key);
            reply(&mut *session.wire, code)
        };
        let checkpoint = match restore {
            Ok(Record::Open(cp)) => *cp,
            Ok(Record::Closed(code)) => return receipt(code),
            Ok(Record::Text(_)) => return receipt(DONE),
            Err(e) => {
                let _ = receipt(FAILED);
                return Err(e);
            }
        };
        let progress = Progress {
            shared: self,
            peer: &name,
            incoming: Some(&key),
            cancelled: &cancelled,
            percent: Cell::new(checkpoint.progress()),
        };
        let mut reader = Receiver {
            shared: self,
            key: &key,
            progress: &progress,
            wire: session.wire,
            next,
            pos: checkpoint.cursor,
            checkpoint,
            saved_text: false,
            edited_while_paused: false,
            due: false,
            staged: None,
        };
        let result = (|| {
            fs::create_dir_all(&self.inbox)?;
            if reader.pos > 0 {
                progress.resuming()?
            }
            if reply(&mut *reader.wire, reader.pos).is_err() {
                reader.replace()?
            }
            let receipt =
                Pump::new(&mut |file, n, total, rate| progress.report(file, n, total, rate))
                    .receive(&mut reader, &self.inbox)?;
            if let Some(text) = receipt.text {
                reader.accept_text(text)?;
                Ok(None)
            } else {
                Ok(Some(receipt))
            }
        })();
        let committed = reader.finish(if result.is_ok() { DONE } else { FAILED });
        self.model.lock().unwrap().remove_suspended(&key);
        if self.stop.load(SeqCst) || cancelled.load(SeqCst) {
            return result.map(|_| ());
        }
        match committed.and_then(|done| result.map(|receipt| (done, receipt))) {
            Ok((true, Some(receipt))) => self.message(
                receipt.message(&name),
                Notice::Received(receipt.single_item()),
            ),
            Ok((true, None)) => (self.notify)(),
            Ok((false, _)) => {}
            Err(e) => {
                self.message(format!("接收中断 · {e}"), Notice::Message);
                return Err(e);
            }
        }
        Ok(())
    }
    pub(super) fn send_stream(
        &self,
        keys: &Identity,
        job: &Job,
        ticket: Option<&Ticket>,
        plan: Plan,
    ) -> io::Result<String> {
        let name = self
            .model
            .lock()
            .unwrap()
            .trust
            .known
            .get(&job.id)
            .cloned()
            .ok_or_else(|| err("未配对"))?;
        let mut id = [0; 16];
        if let Some(t) = ticket {
            id = t.token
        } else {
            getrandom::getrandom(&mut id).map_err(|_| err("无法创建传输编号"))?
        }
        let mut refreshed = Instant::now();
        let progress = Progress {
            shared: self,
            peer: &name,
            incoming: None,
            cancelled: &job.cancelled,
            percent: Cell::new(-1),
        };
        let mut sender = Sender {
            ticket,
            shared: self,
            keys,
            job,
            progress: &progress,
            id,
            serial: self.serial.fetch_add(1, SeqCst),
            next_address: 0,
            connected_address: None,
            wire: None,
            pending: VecDeque::new(),
            base: 0,
            started: false,
            complete: false,
            rewind: false,
        };
        let result = (|| {
            sender.reconnect(false)?;
            if sender.complete {
                return Ok(());
            }
            loop {
                sender.rewind = false;
                let skip = sender.base;
                let result = Pump::new(&mut |file, n, total, rate| {
                    if refreshed.elapsed() >= Duration::from_secs(600) {
                        if let (Some(v), Some(t)) = (self.vault.get(), ticket) {
                            v.touch(t)
                        }
                        refreshed = Instant::now();
                    }
                    progress.report(file, n, total, rate)
                })
                .send_from(
                    &mut io::BufWriter::with_capacity(64 * 1024, &mut sender),
                    &plan,
                    skip,
                );
                let result = result.and_then(|_| sender.finish());
                if !sender.rewind {
                    break result;
                }
            }
        })();
        self.model.lock().unwrap().active.remove(&sender.serial);
        self.changed.notify_all();
        if result.is_err() && sender.started && !self.stop.load(SeqCst) {
            sender.abort();
        }
        result?;
        Ok(name)
    }
}

pub(super) fn send_cancel(
    keys: &Identity,
    pin: &str,
    addr: SocketAddr,
    id: Token,
) -> io::Result<()> {
    let tcp = TcpStream::connect_timeout(&addr, Duration::from_millis(300))?;
    let control = tcp.try_clone()?;
    let mut session = keys.connect(tcp, true)?;
    if session.pin != pin {
        return Err(err("设备身份变化"));
    }
    control.set_read_timeout(Some(Duration::from_millis(500)))?;
    session.wire.write_all(b"X")?;
    session.wire.write_all(&id)?;
    session.wire.flush()?;
    // X has no reply. Give the receiver time to consume it and close.
    // Immediately closing with pending TLS data can reset the connection.
    let _ = session.wire.read(&mut [0]);
    Ok(())
}

struct Sender<'a> {
    shared: &'a Shared,
    keys: &'a Identity,
    job: &'a Job,
    progress: &'a Progress<'a>,
    id: Token,
    ticket: Option<&'a Ticket>,
    serial: usize,
    next_address: usize,
    connected_address: Option<SocketAddr>,
    wire: Option<Wire>,
    pending: VecDeque<u8>,
    base: u64,
    started: bool,
    complete: bool,
    rewind: bool,
}
impl Sender<'_> {
    fn check(&self) -> io::Result<()> {
        if self.shared.stop.load(SeqCst) || self.job.cancelled.load(SeqCst) {
            return Err(err("已取消"));
        }
        Ok(())
    }
    fn addresses(&mut self) -> Vec<SocketAddr> {
        let m = self.shared.model.lock().unwrap();
        m.peers
            .get(&self.job.id)
            .unwrap_or(&self.job.peer)
            .address_batch(&mut self.next_address)
            .to_vec()
    }
    fn abort(&self) {
        let Some(addr) = self.connected_address else {
            return;
        };
        let _ = send_cancel(self.keys, &self.job.id, addr, self.id);
    }
    fn open(&mut self) -> io::Result<()> {
        self.check()?;
        let mut stream = None;
        for addr in self.addresses() {
            self.check()?;
            if let Ok(tcp) = TcpStream::connect_timeout(&addr, Duration::from_millis(1500)) {
                stream = Some((addr, tcp));
                break;
            }
        }
        let (addr, tcp) = stream.ok_or_else(|| io::Error::from(io::ErrorKind::NotConnected))?;
        let control = tcp.try_clone()?;
        self.shared
            .model
            .lock()
            .unwrap()
            .active
            .insert(self.serial, (Some(self.job.id.clone()), tcp.try_clone()?));
        self.check()?;
        let mut session = self.keys.connect(tcp, true)?;
        control.set_read_timeout(Some(Duration::from_secs(15)))?;
        self.check()?;
        if session.pin != self.job.id {
            return Err(err("设备身份变化，已停止传输"));
        }
        self.connected_address = Some(addr);
        let w = &mut *session.wire;
        w.write_all(if self.started || self.ticket.is_some_and(|t| t.active) {
            b"r"
        } else {
            b"R"
        })?;
        w.write_all(&self.id)?;
        w.flush()?;
        let at = offset(w)?;
        if at == DONE {
            self.complete = true;
            return Ok(());
        }
        if !self.started {
            if let (Some(t), Some(v)) = (self.ticket, self.shared.vault.get()) {
                v.activate(t)?
            }
        }
        #[cfg(test)]
        if at > 0 {
            self.shared.model.lock().unwrap().resumed_at = at;
        }
        if !self.started || at < self.base {
            // A cold receiver may have committed less than our live window.
            // Recreate the encoder from the frozen manifest and seek to its
            // durable offset. Never flush stale bytes from the old BufWriter.
            self.rewind = self.started;
            self.started = true;
            self.base = at;
            self.pending.clear();
            self.wire = Some(session.wire);
            if self.rewind {
                return Err(err("回退到持久断点"));
            }
            if at > 0 {
                self.progress.resuming()?
            }
            return Ok(());
        }
        self.advance(at)?;
        let (left, right) = self.pending.as_slices();
        w.write_all(left)?;
        w.write_all(right)?;
        w.flush()?;
        self.wire = Some(session.wire);
        Ok(())
    }
    fn reconnect(&mut self, mut retry: bool) -> io::Result<()> {
        self.wire = None;
        let start = Instant::now();
        let mut delay = Duration::from_millis(400);
        loop {
            self.check()?;
            if retry {
                if start.elapsed() >= LEASE {
                    return Err(err("等待网络恢复超时"));
                }
                self.progress
                    .waiting(!self.started && self.job.peer.addrs.is_empty())?;
                let m = self.shared.model.lock().unwrap();
                self.check()?;
                let _wait = self.shared.changed.wait_timeout(m, delay).unwrap();
                delay = (delay * 2).min(Duration::from_secs(8));
            }
            match self.open() {
                Ok(()) => {
                    if retry {
                        self.progress.resuming()?
                    }
                    return Ok(());
                }
                Err(e) if transient(&e) => retry = true,
                Err(e) => return Err(e),
            }
        }
    }
    fn advance(&mut self, at: u64) -> io::Result<()> {
        if at < self.base || at - self.base > self.pending.len() as u64 {
            return Err(err("无效的续传位置"));
        }
        self.pending.drain(..(at - self.base) as usize);
        self.base = at;
        Ok(())
    }
    fn read_ack(&mut self, finalizing: bool) -> io::Result<()> {
        let result = offset(&mut **self.wire.as_mut().ok_or_else(|| err("连接已关闭"))?);
        match result {
            Ok(DONE) if finalizing => self.complete = true,
            Ok(n) if n > self.base && n % STEP == 0 => self.advance(n)?,
            Ok(_) => return Err(err("无效的传输回执")),
            Err(e) if transient(&e) => self.reconnect(true)?,
            Err(e) => return Err(e),
        }
        if self.complete && !finalizing {
            return Err(err("对端提前结束传输"));
        }
        Ok(())
    }
    fn finish(&mut self) -> io::Result<()> {
        while !self.complete {
            self.check()?;
            self.read_ack(true)?;
        }
        Ok(())
    }
}
impl Write for Sender<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.rewind {
            return Err(err("已切换断点"));
        }
        if buf.is_empty() {
            return Ok(0);
        }
        self.check()?;
        while self.pending.len() >= WINDOW {
            self.read_ack(false)?
        }
        let n = (WINDOW - self.pending.len()).min(buf.len());
        self.pending.extend(&buf[..n]);
        let w = self.wire.as_mut().ok_or_else(|| err("传输已经结束"))?;
        if let Err(e) = w.write_all(&buf[..n]) {
            if !transient(&e) {
                return Err(e);
            }
            self.reconnect(true)?;
        }
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        if self.rewind {
            return Err(err("已切换断点"));
        }
        self.check()?;
        if let Some(w) = &mut self.wire {
            if let Err(e) = w.flush() {
                if !transient(&e) {
                    return Err(e);
                }
                self.reconnect(true)?;
            }
        }
        Ok(())
    }
}
