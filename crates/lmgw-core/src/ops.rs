//! Protocol-agnostic gateway administration (§20).
//!
//! One function per admin action, each `(&SharedState, typed patch) ->
//! Result<Value, String>`. This is exactly what the HTML handlers in [`web`]
//! already do — validate, persist through [`store`], `reload_snapshot()`, poke
//! the affected manager — with the redirect-and-flash removed, so a *second*
//! front end can drive the gateway without re-implementing any of it.
//!
//! Today's consumer is the built-in self-admin MCP tool plane
//! ([`crate::mcp::selfadmin`]). A CLI would be the same functions behind clap.
//!
//! Two conventions hold throughout:
//!
//! - **Patches are sparse.** Every field is `Option`; `None` means "leave as
//!   is". An `update` loads the current row, overlays the provided fields, and
//!   writes it back, so a caller never has to restate the whole record.
//! - **Secrets go out redacted, never round-tripped.** API keys, HF/update
//!   tokens, and MCP `env`/`headers` *values* are replaced by `<set>` on the
//!   way out. Because updates merge against the stored row rather than against
//!   what was read, a redacted read followed by a partial write cannot
//!   overwrite a secret with the placeholder.
//!
//! [`web`]: crate::web
//! [`store`]: crate::store

pub mod backends;
/// The benchmark ops (benchmark design §8.1), typed like [`backends`].
pub mod bench;
/// `candidate_alias_set` (candidate-aliases design §4.1, §4.6) — a child
/// module for the same file-size reason as [`backends`]; the small shared
/// helpers it reaches through `super::` (`candidate_alias_name_taken`,
/// `refuse_if_candidate_alias_name`, the fallback save checks of `fallback`)
/// live in `common` and the `fallback` module and come through the re-exports below.
mod candidate_alias;
pub use candidate_alias::{candidate_alias_set, CandidateAliasPatch};
mod common;
mod gpu_pin;
pub use common::*;
mod reads;
pub use reads::*;
mod routing;
pub use routing::*;
/// A stored credential follows its host: the move check `upstream_set` and
/// `mcp_server_set` run on the row they are about to write.
mod credential_move;
pub use credential_move::RowWriter;
mod upstream_settle;
pub use upstream_settle::*;
/// The plain sentences a row's save answers for a missing field, an address
/// that is not one and a name another row holds.
mod row_words;
pub(crate) use row_words::*;
pub(crate) mod ladder_checks;
pub use ladder_checks::*;
mod local_model;
pub use local_model::*;
mod local_model_checks;
pub use local_model_checks::*;
mod aux_model;
mod local_model_fit;
pub use aux_model::*;
mod image_model;
pub use image_model::*;
mod audio_model;
pub use audio_model::*;
mod audio_tools;
pub use audio_tools::*;
mod voice_lab;
pub use voice_lab::*;
mod voice_library;
pub use voice_library::*;
mod recipes;
pub use recipes::*;
mod huggingface;
pub use huggingface::*;
mod model_get;
pub use model_get::{
    free_model_id, id_of_repo, measure_key, model_fit_again, model_get, model_get_status,
    public_name_of, PassThrough,
};
mod mcp_server;
pub use mcp_server::*;
mod hold;
mod model_find;
pub use hold::*;
pub use model_find::{model_find, LiveHeaders};
mod container_actions;
pub use container_actions::*;
/// The local models whose last start failed, until their next start.
mod failed_starts;
pub use failed_starts::FailedStarts;
mod stopped_by_itself;
pub use stopped_by_itself::StoppedByItself;
/// What a save or delete that dropped a row's container says of it.
mod dropped_words;
mod settings_patch;
pub use settings_patch::*;
mod chat_voice_settings;
/// One fallback per model and alias (openai egress design §14.2): the patch
/// field, the save checks, a rename's rewrites.
pub(crate) mod fallback;
pub use chat_voice_settings::*;
mod chat_feed_settings;
pub use chat_feed_settings::*;
mod devices_settings;
pub use devices_settings::*;
/// Personality profiles' CRUD (personality-profiles design D12), shared by
/// the `/chat/api/profiles*` routes and the self-admin tools.
mod chat_profiles;
pub use chat_profiles::*;
mod realtime_settings;
pub use realtime_settings::*;
mod mcp_host_settings;
pub use mcp_host_settings::*;
mod realtime_budget;
pub use realtime_budget::*;
mod keys;
pub use keys::*;
mod usage_prices;
pub use usage_prices::*;
mod docs_corpora;
pub use docs_corpora::*;
mod agent_catalog;
pub use agent_catalog::*;
#[cfg(test)]
mod tests;
