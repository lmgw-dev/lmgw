//! `model_find` (find-a-model design §9.1, WP4): a model by the name
//! someone said, sized to this computer's card. Shared by
//! `POST /api/op/model_find` and `lmgw__model_find`. It reads. A file that
//! fits by its size needs no header, and its card's marks are by size:
//! `hf_repo` with `fit` reads the header after (D123). Where size alone says
//! no file of an original fits, the walk reads that upload's headers as the
//! file list does, with this install's token and card ([`LiveHeaders`], D17
//! revised 2026-12-11), unless the connection is metered (D68).

use lmgw_api_types::model_find::{FindAnswer, ModelFind, ModelFindArgs};

use tokio::sync::OnceCell;

use crate::find::{self, card::Inputs, Headers, Kind};
use crate::hf::search::LiveHub;
use crate::hf::HfFile;
use crate::modelinfo::fit::CardNow;
use crate::modelinfo::hub_fit::marks::{self, RepoMarks};
use crate::state::SharedState;

/// The walk's header reads (`find::headers`): the file list's marks of the
/// upload (§3.3), on this install's card with its token. On a metered
/// connection it reads none, as the page's own ask doesn't (D68).
pub struct LiveHeaders<'s> {
    state: &'s SharedState,
    metered: OnceCell<Option<String>>,
}

impl<'s> LiveHeaders<'s> {
    pub fn of(state: &'s SharedState) -> Self {
        Self {
            state,
            metered: OnceCell::new(),
        }
    }
}

impl Headers for LiveHeaders<'_> {
    async fn unread(&self) -> Option<String> {
        self.metered
            .get_or_init(|| async {
                match crate::machine::connection_metered(self.state).await {
                    crate::machine::Metered::Yes(how) => {
                        Some(format!("the connection is metered ({how})"))
                    }
                    _ => None,
                }
            })
            .await
            .clone()
    }

    async fn marks(
        &self,
        upload: &str,
        tree: &[HfFile],
        weights: &[String],
        target: &str,
    ) -> RepoMarks {
        marks::repo_marks(
            self.state,
            upload,
            tree,
            weights,
            Some(target),
            marks::Reads::Headers,
        )
        .await
    }
}

/// §4 against the live hub with this install's token (D2), measured with
/// this install's card, download rate, engine and disk.
pub async fn model_find(state: &SharedState, args: ModelFindArgs) -> Result<ModelFind, String> {
    let snap = state.snapshot();
    let card = CardNow::of(state, &snap).await;
    let hub = LiveHub::of(state);
    let headers = LiveHeaders::of(state);
    let found = find::find(
        &hub,
        &headers,
        &args.query,
        args.cursor.as_deref(),
        Inputs::room(card.as_ref()),
    )
    .await?;
    let kind = found
        .origin
        .as_ref()
        .map(|o| o.kind.clone())
        .unwrap_or(Kind::Chat);
    let with_card = matches!(found.answer, FindAnswer::Card | FindAnswer::NothingFits)
        && found.chosen.is_some();
    // The engine and the rate only matter to a card with a file: the
    // engine's check asks Podman and maybe a registry.
    let (engine, downloads_rate) = match with_card {
        true => (
            crate::hf::rate::engine(state, kind.target()).await,
            crate::hf::rate::of_downloads(state).await,
        ),
        false => (
            crate::hf::rate::Engine::NotKnown("no file to fetch".into()),
            None,
        ),
    };
    let dir = crate::hf::models_dir_for_target(&snap.settings, kind.target());
    let disk_free = (!dir.trim().is_empty())
        .then(|| crate::backends::paths::free_bytes(std::path::Path::new(&dir)))
        .flatten();
    let inputs = Inputs {
        card,
        downloads_rate,
        engine,
        disk_free,
        token_set: !snap.settings.hf_token.trim().is_empty(),
    };
    Ok(find::card::answer(
        &found,
        &inputs,
        &find::card::Lists::of(&args),
    ))
}
