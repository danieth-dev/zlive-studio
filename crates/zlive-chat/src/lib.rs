#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
#![forbid(unsafe_code)]

pub mod kick;
pub mod twitch;
pub mod youtube;

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};

use zlive_core::{DestinationConfig, PlatformKind};

const MAX_CHAT_HISTORY: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatConnectionState {
    Disconnected,
    Connecting,
    Connected,
    Unsupported(String),
    Error(String),
}

#[derive(Debug, Clone)]
pub struct ChatMessage {
    pub destination_id: String,
    pub platform: PlatformKind,
    pub channel: String,
    pub author: String,
    pub author_color: [u8; 3],
    pub text: String,
    pub timestamp_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatChannelSpec {
    pub destination_id: String,
    pub name: String,
    pub platform: PlatformKind,
    pub channel: String,
}

pub enum ChatEvent {
    Message(ChatMessage),
    Status {
        dest_id: String,
        state: ChatConnectionState,
    },
}

struct WorkerHandle {
    spec: ChatChannelSpec,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl WorkerHandle {
    fn stop_and_detach(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.join.take();
    }
}

/// Manages real-time read-only multichat workers for configured stream destinations.
pub struct ChatManager {
    enabled: bool,
    workers: HashMap<String, WorkerHandle>,
    statuses: HashMap<String, ChatConnectionState>,
    messages: VecDeque<ChatMessage>,
    unread_count: usize,
    tx: mpsc::Sender<ChatEvent>,
    rx: mpsc::Receiver<ChatEvent>,
}

impl Default for ChatManager {
    fn default() -> Self {
        Self::new()
    }
}

impl ChatManager {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            enabled: true,
            workers: HashMap::new(),
            statuses: HashMap::new(),
            messages: VecDeque::with_capacity(MAX_CHAT_HISTORY),
            unread_count: 0,
            tx,
            rx,
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        if self.enabled == enabled {
            return;
        }
        self.enabled = enabled;
        if !enabled {
            for w in self.workers.values_mut() {
                w.stop_and_detach();
            }
            self.workers.clear();
            for st in self.statuses.values_mut() {
                if !matches!(st, ChatConnectionState::Unsupported(_)) {
                    *st = ChatConnectionState::Disconnected;
                }
            }
        }
    }

    pub fn messages(&self) -> &VecDeque<ChatMessage> {
        &self.messages
    }

    pub fn unread_count(&self) -> usize {
        self.unread_count
    }

    pub fn clear_unread(&mut self) {
        self.unread_count = 0;
    }

    pub fn clear_messages(&mut self) {
        self.messages.clear();
        self.unread_count = 0;
    }

    pub fn status(&self, dest_id: &str) -> ChatConnectionState {
        self.statuses
            .get(dest_id)
            .cloned()
            .unwrap_or(ChatConnectionState::Disconnected)
    }

    /// Synchronizes active chat workers with the configured stream destinations.
    pub fn sync_destinations(&mut self, destinations: &[DestinationConfig]) {
        let specs: Vec<ChatChannelSpec> = destinations
            .iter()
            .filter(|d| !d.chat_channel.trim().is_empty())
            .map(|d| ChatChannelSpec {
                destination_id: d.id.clone(),
                name: d.name.clone(),
                platform: d.platform,
                channel: d.chat_channel.trim().to_string(),
            })
            .collect();

        if !self.enabled {
            self.statuses
                .retain(|id, _| specs.iter().any(|s| &s.destination_id == id));
            for spec in &specs {
                self.statuses
                    .entry(spec.destination_id.clone())
                    .or_insert(ChatConnectionState::Disconnected);
            }
            return;
        }

        let wanted_ids: Vec<String> = specs.iter().map(|s| s.destination_id.clone()).collect();
        self.workers.retain(|id, w| {
            if !wanted_ids.contains(id) {
                w.stop_and_detach();
                false
            } else {
                true
            }
        });
        self.statuses.retain(|id, _| wanted_ids.contains(id));

        for spec in specs {
            if let Some(existing) = self.workers.get_mut(&spec.destination_id) {
                if existing.spec == spec {
                    continue;
                }
                existing.stop_and_detach();
                self.workers.remove(&spec.destination_id);
            }

            match spec.platform {
                PlatformKind::Twitch | PlatformKind::Kick | PlatformKind::YouTube => {
                    let stop = Arc::new(AtomicBool::new(false));
                    let stop_c = Arc::clone(&stop);
                    let tx = self.tx.clone();
                    let id = spec.destination_id.clone();
                    let chan = spec.channel.clone();
                    let platform = spec.platform;
                    let join = thread::Builder::new()
                        .name(format!("zlive-chat-{}", platform.label()))
                        .spawn(move || match platform {
                            PlatformKind::Twitch => twitch::run_twitch_worker(id, chan, stop_c, tx),
                            PlatformKind::Kick => kick::run_kick_worker(id, chan, stop_c, tx),
                            PlatformKind::YouTube => {
                                youtube::run_youtube_worker(id, chan, stop_c, tx)
                            }
                            _ => {}
                        })
                        .ok();

                    self.statuses
                        .insert(spec.destination_id.clone(), ChatConnectionState::Connecting);
                    self.workers.insert(
                        spec.destination_id.clone(),
                        WorkerHandle { spec, stop, join },
                    );
                }
                other => {
                    self.statuses.insert(
                        spec.destination_id.clone(),
                        ChatConnectionState::Unsupported(format!(
                            "Chat nativo de {} no disponible aún",
                            other.label()
                        )),
                    );
                }
            }
        }
    }

    /// Drains incoming chat messages and status updates. Returns `true` if new events arrived.
    pub fn poll_events(&mut self, sidebar_open: bool) -> bool {
        let mut unused = Vec::new();
        self.poll_events_into(sidebar_open, &mut unused)
    }

    /// Drains incoming chat messages and status updates, pushing newly received messages to `out_messages`.
    pub fn poll_events_into(
        &mut self,
        sidebar_open: bool,
        out_messages: &mut Vec<ChatMessage>,
    ) -> bool {
        let mut updated = false;
        while let Ok(ev) = self.rx.try_recv() {
            updated = true;
            match ev {
                ChatEvent::Message(msg) => {
                    out_messages.push(msg.clone());
                    if self.messages.len() >= MAX_CHAT_HISTORY {
                        self.messages.pop_front();
                    }
                    self.messages.push_back(msg);
                    if !sidebar_open {
                        self.unread_count = self.unread_count.saturating_add(1);
                    }
                }
                ChatEvent::Status { dest_id, state } => {
                    self.statuses.insert(dest_id, state);
                }
            }
        }
        if sidebar_open {
            self.unread_count = 0;
        }
        updated
    }
}

impl Drop for ChatManager {
    fn drop(&mut self) {
        for w in self.workers.values_mut() {
            w.stop_and_detach();
        }
    }
}
