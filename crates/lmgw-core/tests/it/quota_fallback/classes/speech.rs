//! A spoken response handed to its fallback (`proxy::synthesize::hand_on`):
//! the alias `tts-a` answers its first clauses at 24 kHz and then an
//! exhausted quota; its fallback `tts-f` speaks at 16 kHz. Nothing is spoken
//! twice, the result names the model that spoke each part, the clauses of
//! both join into one file at the first clause's rate, and each upstream's
//! row carries the characters it spoke.

use lmgw_api_types::voice_lab::VoiceGenerateArgs;

use super::*;
use crate::support::audio_world::wav_bytes;

/// The text `audio__speak` is given: four sentences, four clauses.
const TEXT: &str = "The first one is here. The second one is here. The third one is here. \
                    The fourth one is here.";

/// `tts-a` on an `openai` row that answers its first `ok` speech requests
/// with 24 kHz audio and every one after them with an exhausted quota, and
/// `tts-f`, its fallback, on a row of its own that speaks at 16 kHz; the
/// two mocks.
async fn voices(g: &Gpu, ok: u64) -> (MockServer, MockServer) {
    let a = MockServer::builder().start().await;
    if ok > 0 {
        Mock::given(method("POST"))
            .and(path("/audio/speech"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "audio/wav")
                    .set_body_bytes(wav_bytes(24_000, 2_400)),
            )
            .up_to_n_times(ok)
            .with_priority(1)
            .mount(&a)
            .await;
    }
    Mock::given(method("POST"))
        .and(path("/audio/speech"))
        .respond_with(ResponseTemplate::new(429).set_body_json(quota_body()))
        .with_priority(2)
        .mount(&a)
        .await;
    tts_alias(g, "tts-a", &a.uri(), Protocol::Openai).await;
    let f = MockServer::builder().start().await;
    Mock::given(method("POST"))
        .and(path("/v1/audio/speech"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "audio/wav")
                .set_body_bytes(wav_bytes(16_000, 1_600)),
        )
        .mount(&f)
        .await;
    tts_alias(
        g,
        "tts-f",
        &format!("{}/v1", f.uri()),
        Protocol::OpenaiCompatible,
    )
    .await;
    set_fallback(&g.state, "models", "tts-a", Some("tts-f")).await;
    (a, f)
}

/// [`upstream_alias`], published as a text-to-speech model.
async fn tts_alias(g: &Gpu, alias: &str, base_url: &str, protocol: Protocol) {
    upstream_alias(g, alias, base_url, protocol).await;
    sqlx::query("UPDATE models SET capabilities_override = ?1 WHERE alias = ?2")
        .bind(json!({"capabilities": {"task": "tts"}}).to_string())
        .bind(alias)
        .execute(&g.state.db)
        .await
        .unwrap();
    g.state.reload_snapshot().await.unwrap();
}

/// `audio__speak` of [`TEXT`] on `tts-a`: the result's text and its WAV.
async fn speak(gw: &Gw) -> (String, Vec<u8>) {
    let r =
        crate::media_tools::call(gw, "audio__speak", json!({"model": "tts-a", "text": TEXT})).await;
    assert_eq!(r["isError"], json!(false), "{r}");
    let text = crate::media_tools::text_of(&r);
    let data = r["content"][1]["data"]
        .as_str()
        .unwrap_or_else(|| panic!("{r}"));
    let wav = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, data).unwrap();
    (text, wav)
}

/// The WAV's sample rate and length.
fn rate_and_ms(wav: &[u8]) -> (u32, u64) {
    let rate = u32::from_le_bytes(wav[24..28].try_into().unwrap());
    let data = u32::from_le_bytes(wav[40..44].try_into().unwrap());
    (rate, u64::from(data / 2) * 1000 / u64::from(rate))
}

/// The rows of `tts-a`'s response once there are `n`: each one's
/// upstream, status and characters, the attempt's (`429`) first.
async fn by_upstream(g: &Gpu, n: usize) -> Vec<(String, i64, Option<i64>)> {
    let mut rows: Vec<_> = rows(g, "tts-a", n)
        .await
        .into_iter()
        .map(|r| (r.upstream_name.unwrap_or_default(), r.status, r.chars_in))
        .collect();
    rows.sort_by_key(|(up, status, _)| (-status, up.clone()));
    rows
}

/// The characters of the first two sentences of [`TEXT`], and of the
/// last two: what each upstream is sent when the third is handed on.
const FIRST_TWO: i64 = 22 + 23;
const LAST_TWO: i64 = 22 + 23;

#[tokio::test]
async fn a_text_whose_first_clause_is_handed_on_is_the_fallback_s() {
    let (g, gw) = world().await;
    let (a, f) = voices(&g, 0).await;
    let (text, wav) = speak(&gw).await;
    assert!(
        text.contains(" with tts-f, the fallback for tts-a,"),
        "{text}"
    );
    assert_eq!(
        posts(&a, "/audio/speech").await,
        1,
        "one clause tried there"
    );
    assert_eq!(posts(&f, "/v1/audio/speech").await, 4, "every clause once");
    // Four clauses of 100 ms, all at the fallback's rate.
    assert_eq!(rate_and_ms(&wav), (16_000, 400));
    let rows = by_upstream(&g, 2).await;
    assert_eq!(
        rows,
        [
            ("platform-tts-a".to_string(), 429, None),
            (
                "platform-tts-f".to_string(),
                200,
                Some(FIRST_TWO + LAST_TWO)
            ),
        ],
        "no row of its own for a route that spoke nothing"
    );
}

#[tokio::test]
async fn a_text_handed_on_at_its_third_clause_names_both_and_charges_each() {
    let (g, gw) = world().await;
    let (a, f) = voices(&g, 2).await;
    let (text, wav) = speak(&gw).await;
    assert!(
        text.contains(
            " with tts-a (clauses 1–2), then tts-f, the fallback for tts-a (clauses 3–4),"
        ),
        "{text}"
    );
    assert_eq!(
        posts(&a, "/audio/speech").await,
        3,
        "two spoken, one refused"
    );
    assert_eq!(
        posts(&f, "/v1/audio/speech").await,
        2,
        "nothing spoken twice"
    );
    // Four clauses of 100 ms, joined at the first clause's 24 kHz.
    assert_eq!(rate_and_ms(&wav), (24_000, 400));
    let rows = by_upstream(&g, 3).await;
    assert_eq!(
        rows,
        [
            ("platform-tts-a".to_string(), 429, None),
            ("platform-tts-a".to_string(), 200, Some(FIRST_TWO)),
            ("platform-tts-f".to_string(), 200, Some(LAST_TWO)),
        ],
        "each upstream's row has the characters it spoke"
    );
}

/// A voice-lab round whose second candidate is handed on: the round names
/// the model that spoke its first, the later ones name their own.
#[tokio::test]
async fn a_voice_lab_round_names_who_spoke_each_candidate() {
    let (g, _gw) = world().await;
    let (_a, f) = voices(&g, 1).await;
    let args = VoiceGenerateArgs {
        alias: "tts-a".into(),
        text: Some("Hello there friend.".into()),
        count: Some(3),
        ..Default::default()
    };
    let round = lmgw_core::voice_lab::generate::generate(&g.state, &args)
        .await
        .unwrap_or_else(|e| panic!("{}", e.message));
    assert_eq!(round.answered_by, "tts-a");
    assert_eq!(round.upstream, "platform-tts-a");
    assert_eq!(round.candidates.len(), 3);
    assert!(round.candidates[0].spoken_by.is_none());
    for c in &round.candidates[1..] {
        let by = c.spoken_by.as_ref().unwrap_or_else(|| panic!("{c:?}"));
        assert_eq!(by.answered_by, "tts-f");
        assert_eq!(by.fallback_reason.as_deref(), Some("quota"));
        assert_eq!(by.upstream, "platform-tts-f");
    }
    assert_eq!(posts(&f, "/v1/audio/speech").await, 2);

    // Every candidate handed on: the round is the fallback's.
    let (g, _gw) = world().await;
    let _mocks = voices(&g, 0).await;
    let round = lmgw_core::voice_lab::generate::generate(&g.state, &args)
        .await
        .unwrap_or_else(|e| panic!("{}", e.message));
    assert_eq!(round.answered_by, "tts-f");
    assert_eq!(round.fallback_reason.as_deref(), Some("quota"));
    assert_eq!(round.upstream, "platform-tts-f");
    assert!(round.candidates.iter().all(|c| c.spoken_by.is_none()));
}
