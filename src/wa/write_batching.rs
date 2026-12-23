use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

use crate::storage::AppStorage;

const WRITE_BATCH_WINDOW_MS: u64 = 40;
const WRITE_BATCH_MAX_OPS: usize = 64;

#[derive(Debug, Clone)]
pub(super) enum StorageWriteOp {
    AvatarFound {
        jid: String,
        pic_id: String,
        avatar_path: String,
        checked_at: i64,
    },
    AvatarTouchChecked {
        jid: String,
        checked_at: i64,
    },
    AvatarNotFound {
        jid: String,
        checked_at: i64,
    },
    MediaLocalPath {
        chat_jid: String,
        message_id: String,
        local_path: String,
        thumb_path: Option<String>,
    },
    MediaError {
        chat_jid: String,
        message_id: String,
        error: String,
    },
    StatusViewed {
        status_id: String,
        viewed_at: i64,
    },
    StatusMediaPaths {
        status_id: String,
        local_path: Option<String>,
        thumb_path: Option<String>,
    },
    ChannelPostLocalPath {
        channel_jid: String,
        post_id: String,
        local_path: String,
    },
}

enum BatchMsg {
    Op(StorageWriteOp),
    Flush(oneshot::Sender<()>),
}

#[derive(Clone)]
pub(super) struct WriteBatcher {
    tx: mpsc::UnboundedSender<BatchMsg>,
    #[cfg_attr(not(test), allow(dead_code))]
    batches_committed: Arc<AtomicUsize>,
    #[cfg_attr(not(test), allow(dead_code))]
    ops_applied: Arc<AtomicUsize>,
}

impl WriteBatcher {
    pub(super) fn spawn(storage: Arc<Mutex<AppStorage>>) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let batches_committed = Arc::new(AtomicUsize::new(0));
        let ops_applied = Arc::new(AtomicUsize::new(0));
        let batches_c = batches_committed.clone();
        let ops_c = ops_applied.clone();

        tokio::spawn(async move {
            run_batcher_loop(storage, rx, batches_c, ops_c).await;
        });

        Self {
            tx,
            batches_committed,
            ops_applied,
        }
    }

    pub(super) fn enqueue(&self, op: StorageWriteOp) {
        let _ = self.tx.send(BatchMsg::Op(op));
    }

    pub(super) async fn flush(&self) {
        let (reply_tx, reply_rx) = oneshot::channel();
        if self.tx.send(BatchMsg::Flush(reply_tx)).is_ok() {
            let _ = reply_rx.await;
        }
    }

    #[cfg(test)]
    pub(super) fn stats(&self) -> (usize, usize) {
        (
            self.batches_committed.load(Ordering::Relaxed),
            self.ops_applied.load(Ordering::Relaxed),
        )
    }
}

async fn run_batcher_loop(
    storage: Arc<Mutex<AppStorage>>,
    mut rx: mpsc::UnboundedReceiver<BatchMsg>,
    batches_committed: Arc<AtomicUsize>,
    ops_applied: Arc<AtomicUsize>,
) {
    loop {
        let first = match rx.recv().await {
            Some(msg) => msg,
            None => break,
        };

        let mut ops = Vec::with_capacity(16);
        let mut waiters = Vec::new();
        let mut closed = false;

        match first {
            BatchMsg::Op(op) => ops.push(op),
            BatchMsg::Flush(reply) => {
                let _ = reply.send(());
                continue;
            }
        }

        let deadline = Instant::now() + Duration::from_millis(WRITE_BATCH_WINDOW_MS);
        while ops.len() < WRITE_BATCH_MAX_OPS {
            while ops.len() < WRITE_BATCH_MAX_OPS {
                match rx.try_recv() {
                    Ok(BatchMsg::Op(op)) => ops.push(op),
                    Ok(BatchMsg::Flush(reply)) => {
                        waiters.push(reply);
                        break;
                    }
                    Err(mpsc::error::TryRecvError::Empty) => break,
                    Err(mpsc::error::TryRecvError::Disconnected) => {
                        closed = true;
                        break;
                    }
                }
            }
            if !waiters.is_empty() || closed || ops.len() >= WRITE_BATCH_MAX_OPS {
                break;
            }

            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Some(BatchMsg::Op(op))) => ops.push(op),
                Ok(Some(BatchMsg::Flush(reply))) => {
                    waiters.push(reply);
                    break;
                }
                Ok(None) => {
                    closed = true;
                    break;
                }
                Err(_) => break,
            }
        }

        let coalesced = coalesce_ops(ops);
        let count = coalesced.len();
        if count > 0
            && let Ok(store) = storage.lock()
        {
            let _ = store.run_in_transaction(|s| {
                for op in &coalesced {
                    apply_op(s, op);
                }
                Ok(())
            });
            batches_committed.fetch_add(1, Ordering::Relaxed);
            ops_applied.fetch_add(count, Ordering::Relaxed);
        }

        for reply in waiters {
            let _ = reply.send(());
        }

        if closed {
            break;
        }
    }
}

fn apply_op(store: &AppStorage, op: &StorageWriteOp) {
    match op {
        StorageWriteOp::AvatarFound {
            jid,
            pic_id,
            avatar_path,
            checked_at,
        } => {
            let _ = store.set_avatar_found(jid, pic_id, avatar_path, *checked_at);
        }
        StorageWriteOp::AvatarTouchChecked { jid, checked_at } => {
            let _ = store.touch_avatar_checked(jid, *checked_at);
        }
        StorageWriteOp::AvatarNotFound { jid, checked_at } => {
            let _ = store.set_avatar_not_found(jid, *checked_at);
        }
        StorageWriteOp::MediaLocalPath {
            chat_jid,
            message_id,
            local_path,
            thumb_path,
        } => {
            let _ = store.update_message_media_local_path(
                chat_jid,
                message_id,
                local_path,
                thumb_path.as_deref(),
            );
        }
        StorageWriteOp::MediaError {
            chat_jid,
            message_id,
            error,
        } => {
            let _ = store.update_message_media_error(chat_jid, message_id, Some(error.as_str()));
        }
        StorageWriteOp::StatusViewed {
            status_id,
            viewed_at,
        } => {
            let _ = store.mark_status_viewed(status_id, *viewed_at);
        }
        StorageWriteOp::StatusMediaPaths {
            status_id,
            local_path,
            thumb_path,
        } => {
            let _ = store.update_status_media_paths(
                status_id,
                local_path.as_deref(),
                thumb_path.as_deref(),
            );
        }
        StorageWriteOp::ChannelPostLocalPath {
            channel_jid,
            post_id,
            local_path,
        } => {
            let _ = store.update_channel_post_local_path(channel_jid, post_id, local_path);
        }
    }
}

pub(super) fn coalesce_ops(ops: Vec<StorageWriteOp>) -> Vec<StorageWriteOp> {
    let mut avatar_idx: HashMap<String, usize> = HashMap::new();
    let mut media_idx: HashMap<(String, String), usize> = HashMap::new();
    let mut status_viewed_idx: HashMap<String, usize> = HashMap::new();
    let mut status_media_idx: HashMap<String, usize> = HashMap::new();
    let mut channel_post_idx: HashMap<(String, String), usize> = HashMap::new();

    let mut slots: Vec<Option<StorageWriteOp>> = Vec::with_capacity(ops.len());

    for op in ops {
        match &op {
            StorageWriteOp::AvatarFound { jid, .. }
            | StorageWriteOp::AvatarNotFound { jid, .. } => {
                if let Some(&prev) = avatar_idx.get(jid) {
                    slots[prev] = None;
                }
                avatar_idx.insert(jid.clone(), slots.len());
                slots.push(Some(op));
            }
            StorageWriteOp::AvatarTouchChecked { jid, checked_at } => {
                if let Some(&prev) = avatar_idx.get(jid) {
                    let merged = match slots[prev].take() {
                        Some(StorageWriteOp::AvatarFound {
                            jid,
                            pic_id,
                            avatar_path,
                            ..
                        }) => StorageWriteOp::AvatarFound {
                            jid,
                            pic_id,
                            avatar_path,
                            checked_at: *checked_at,
                        },
                        Some(StorageWriteOp::AvatarNotFound { jid, .. }) => {
                            StorageWriteOp::AvatarNotFound {
                                jid,
                                checked_at: *checked_at,
                            }
                        }
                        _ => op.clone(),
                    };
                    avatar_idx.insert(jid.clone(), slots.len());
                    slots.push(Some(merged));
                    continue;
                }
                avatar_idx.insert(jid.clone(), slots.len());
                slots.push(Some(op));
            }
            StorageWriteOp::MediaLocalPath {
                chat_jid,
                message_id,
                local_path,
                thumb_path,
            } => {
                let key = (chat_jid.clone(), message_id.clone());
                if let Some(&prev) = media_idx.get(&key) {
                    if let Some(StorageWriteOp::MediaLocalPath {
                        thumb_path: prev_thumb,
                        ..
                    }) = slots[prev].take()
                    {
                        let merged = StorageWriteOp::MediaLocalPath {
                            chat_jid: chat_jid.clone(),
                            message_id: message_id.clone(),
                            local_path: local_path.clone(),
                            thumb_path: thumb_path.clone().or(prev_thumb),
                        };
                        media_idx.insert(key, slots.len());
                        slots.push(Some(merged));
                        continue;
                    }
                }
                media_idx.insert(key, slots.len());
                slots.push(Some(op));
            }
            StorageWriteOp::MediaError {
                chat_jid,
                message_id,
                ..
            } => {
                let key = (chat_jid.clone(), message_id.clone());
                if let Some(&prev) = media_idx.get(&key) {
                    slots[prev] = None;
                }
                media_idx.insert(key, slots.len());
                slots.push(Some(op));
            }
            StorageWriteOp::StatusViewed { status_id, .. } => {
                if let Some(&prev) = status_viewed_idx.get(status_id) {
                    slots[prev] = None;
                }
                status_viewed_idx.insert(status_id.clone(), slots.len());
                slots.push(Some(op));
            }
            StorageWriteOp::StatusMediaPaths {
                status_id,
                local_path,
                thumb_path,
            } => {
                if let Some(&prev) = status_media_idx.get(status_id) {
                    if let Some(StorageWriteOp::StatusMediaPaths {
                        local_path: prev_local,
                        thumb_path: prev_thumb,
                        ..
                    }) = slots[prev].take()
                    {
                        let merged = StorageWriteOp::StatusMediaPaths {
                            status_id: status_id.clone(),
                            local_path: local_path.clone().or(prev_local),
                            thumb_path: thumb_path.clone().or(prev_thumb),
                        };
                        status_media_idx.insert(status_id.clone(), slots.len());
                        slots.push(Some(merged));
                        continue;
                    }
                }
                status_media_idx.insert(status_id.clone(), slots.len());
                slots.push(Some(op));
            }
            StorageWriteOp::ChannelPostLocalPath {
                channel_jid,
                post_id,
                ..
            } => {
                let key = (channel_jid.clone(), post_id.clone());
                if let Some(&prev) = channel_post_idx.get(&key) {
                    slots[prev] = None;
                }
                channel_post_idx.insert(key, slots.len());
                slots.push(Some(op));
            }
        }
    }

    slots.into_iter().flatten().collect()
}
