//! UI-thread delivery. Progress never allocates a notification. A burst of
//! transfers takes constant space while a native dialog blocks the UI.
use super::*;

// Only the final local basename crosses the UI boundary. Text data never does.
#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Arrival {
    Files {
        message: String,
        item: Option<String>,
    },
    Text {
        message: String,
    },
}
const MAX_BATCH: usize = 32;

pub(super) enum Notice {
    Status,
    Message,
    Received(Option<String>),
    Sent,
}
#[derive(Default)]
pub(super) struct Notices {
    received: usize,
    files: Vec<Arrival>,
    last_sent: String,
    sent: usize,
    last: String,
    message: String,
    clipboard: String,
}
impl Notices {
    pub fn push(&mut self, kind: Notice, text: &str) {
        match kind {
            Notice::Status => return,
            Notice::Message => return text.clone_into(&mut self.message),
            Notice::Received(item) => {
                self.received += 1;
                if self.received <= MAX_BATCH {
                    self.files.push(Arrival::Files {
                        message: text.into(),
                        item,
                    });
                }
            }
            Notice::Sent => {
                self.sent += 1;
                text.clone_into(&mut self.last_sent);
            }
        }
        text.clone_into(&mut self.last);
    }
    pub fn into_arrivals(mut self) -> Vec<Arrival> {
        if self.received > MAX_BATCH {
            self.files.clear();
            self.files.push(Arrival::Files {
                message: format!("已收到 {} 批文件", self.received),
                item: None,
            });
        }
        if !self.clipboard.is_empty() {
            self.files.push(Arrival::Text {
                message: self.clipboard,
            });
        }
        self.files
    }

    pub fn local_feedback(&self) -> String {
        match self.sent {
            0 => self.message.clone(),
            1 if self.message.is_empty() => self.last_sent.clone(),
            n if self.message.is_empty() => format!("已送达 {n} 个任务"),
            n => format!("已送达 {n} 个任务 · {}", self.message),
        }
    }

    pub fn only_sent(&self) -> bool {
        self.sent > 0 && self.received == 0 && self.message.is_empty() && self.clipboard.is_empty()
    }
    pub fn summary(&self) -> String {
        if self.received + self.sent == 1 && self.message.is_empty() && self.clipboard.is_empty() {
            return self.last.clone();
        }
        let mut parts = Vec::new();
        if !self.clipboard.is_empty() {
            parts.push(self.clipboard.clone());
        }
        if self.received > 0 {
            parts.push(format!("已收到 {} 批文件", self.received));
        }
        if self.sent > 0 {
            parts.push(format!("已送达 {} 个任务", self.sent));
        }
        if !self.message.is_empty() {
            parts.push(self.message.clone());
        }
        parts.join(" · ")
    }
}

impl Hub {
    /// Consume a batch once, then snapshot counts after any clipboard write.
    pub fn poll(&self, copy: impl FnOnce(&str) -> bool) -> View {
        self.snapshot(Some(self.take_notices(copy)))
    }

    pub fn poll_notice(&self, copy: impl FnOnce(&str) -> bool) -> String {
        self.take_notices(copy).summary()
    }

    /// Called on the UI thread, serialized with manual copies. Workers can
    /// append more texts while the system clipboard is busy.
    fn take_notices(&self, copy: impl FnOnce(&str) -> bool) -> Notices {
        let mut m = self.shared.model.lock().unwrap();
        let mut batch = std::mem::take(&mut m.notices);
        let Some((key, name)) = m.auto_copy_from.take() else {
            return batch;
        };
        let Some((_, text)) = m.texts.back().filter(|(k, _)| *k == key) else {
            return batch;
        };
        let text = text.clone();
        drop(m);
        batch.clipboard = if copy(&text) {
            match self.finish_copy(Some(&key)) {
                Ok(()) => format!("已复制 {name} 的文本，可直接粘贴"),
                Err(e) => format!("已复制，未能清除本地记录 · {e}"),
            }
        } else {
            "剪贴板暂不可用，请打开快传复制收到的文本".into()
        };
        batch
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
        match self.finish_copy(None) {
            Ok(()) => self
                .shared
                .message("已复制收到的文本".into(), Notice::Status),
            Err(e) => self
                .shared
                .message(format!("已复制，未能清除本地记录 · {e}"), Notice::Message),
        }
    }
    fn finish_copy(&self, key: Option<&resume::Key>) -> io::Result<()> {
        let mut m = self.shared.model.lock().unwrap();
        let Some((key, _)) = m.texts.iter().find(|(k, _)| key.is_none_or(|key| key == k)) else {
            return Ok(());
        };
        let key = key.clone();
        if m.auto_copy_from.as_ref().is_some_and(|(k, _)| *k == key) {
            m.auto_copy_from = None;
        }
        if let Some(vault) = self.shared.vault.get() {
            // Don't advance the inbox past a record that would reappear
            // at restart. Leave it available for an explicit retry.
            drop(m);
            vault.put(&key, Record::Closed(resume::DONE))?;
            m = self.shared.model.lock().unwrap();
        }
        m.texts.retain(|(k, _)| *k != key);
        Ok(())
    }
}
