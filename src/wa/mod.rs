//! Worker assíncrono Tokio para o protocolo Multi-Device (`whatsapp-rust 0.9`).
//!
//! Isola todo I/O de rede e protocolo da thread gráfica, recebendo comandos via
//! `WaCommand` e emitindo eventos via `WaEvent`. Escritas de alta frequência são agrupadas
//! em lote pelo submódulo `write_batching` antes de persistir no SQLite.

mod actions;
mod calls_communities;
mod channels;
mod media;
mod proto;
mod status;
mod sync;
mod worker;
mod write_batching;
#[cfg(test)]
mod tests;

pub use self::worker::spawn_worker;

pub(super) const AVATAR_FOUND_TTL_SECS: i64 = 24 * 3600;

pub(super) const AVATAR_NOT_FOUND_TTL_SECS: i64 = 6 * 3600;

pub(super) const GROUP_OVERVIEW_BATCH_SIZE: usize = 50;

pub(super) const PIC_LOOKUP_TIMEOUT_SECS: u64 = 4;

pub(super) const AVATAR_CONCURRENCY: usize = 10;

pub(super) const GROUP_AVATAR_CONCURRENCY: usize = 8;

pub(super) const NEWSLETTER_TIMEOUT_SECS: u64 = 5;

pub(super) const REFRESH_DEBOUNCE_MS: u64 = 350;

pub(super) const REFRESH_MAX_WAIT_MS: u64 = 1200;

pub(super) const EVENT_QUEUE_CAPACITY: usize = 16_384;

pub(super) const MEDIA_BACKFILL_BATCH_SIZE: usize = 500;

pub(super) const WA_MEDIA_HOST: &str = "https://pps.whatsapp.net";

pub(super) const WA_MMG_HOST: &str = "https://mmg.whatsapp.net";

pub(super) const COMMUNITY_SUBGROUP_CONCURRENCY: usize = 4;

pub(super) const COMMUNITY_SYNC_TIMEOUT_SECS: u64 = 6;

pub(super) const STATUS_BROADCAST_JID: &str = "status@broadcast";
