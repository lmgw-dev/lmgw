//! The audio routes' fallbacks: an upload to an unreachable upstream sent
//! again to the fallback, speech, a held ASR row, a chain of two and a loop
//! met at use.

use lmgw_core::realtime::audio::pcm::write_wav_pcm16_mono;

use super::*;

/// `POST /v1/audio/transcriptions` of a short WAV, as an upload, to
/// `model`.
async fn transcribe(gw: &Gw, model: &str) -> reqwest::Response {
    let wav = write_wav_pcm16_mono(&[0i16; 1600], 16_000).unwrap();
    let form = reqwest::multipart::Form::new()
        .text("model", model.to_string())
        .part(
            "file",
            reqwest::multipart::Part::bytes(wav)
                .file_name("clip.wav")
                .mime_str("audio/wav")
                .unwrap(),
        );
    gw.client()
        .post(format!("{gw}/v1/audio/transcriptions"))
        .multipart(form)
        .send()
        .await
        .unwrap()
}

/// What OpenAI's transcription answer says.
async fn said(resp: reqwest::Response) -> String {
    let v: Value = resp.json().await.unwrap();
    v["text"].as_str().unwrap_or_default().to_string()
}

#[tokio::test]
async fn an_upload_to_an_unreachable_upstream_is_sent_again_to_the_fallback() {
    let (g, gw) = world().await;
    let (base, _held) = refusing();
    upstream_alias(&g, "a", &base, Protocol::OpenaiCompatible).await;

    // Without a fallback: the 502 of kind unreachable, one row.
    unreachable_502(transcribe(&gw, "a").await).await;
    let all = rows(&g, "a", 1).await;
    assert_eq!(
        (all[0].status, all[0].error_kind.as_deref()),
        (502, Some("unreachable")),
        "{:?}",
        all[0]
    );

    let b = serving(&g, "b").await;
    set_fallback(&g.state, "models", "a", Some("b")).await;
    let resp = transcribe(&gw, "a").await;
    answered_by(&resp, r#""b";reason=unreachable"#);
    assert_eq!(said(resp).await, "from b");
    handed_rows(&rows(&g, "a", 3).await[1..], "audio", "b", "unreachable");
    // The fallback got the upload once, with its own model and the file.
    let got = b.received_requests().await.unwrap();
    let uploads: Vec<_> = got
        .iter()
        .filter(|r| r.url.path() == "/v1/audio/transcriptions")
        .collect();
    assert_eq!(uploads.len(), 1);
    let body = String::from_utf8_lossy(&uploads[0].body);
    assert!(
        body.contains("gpt-test") && body.contains("clip.wav"),
        "{body}"
    );
    assert!(body.contains("RIFF"), "the file went with it");
}

#[tokio::test]
async fn speech_on_an_unreachable_upstream_is_spoken_by_the_fallback() {
    let (g, gw) = world().await;
    let (base, _held) = refusing();
    upstream_alias(&g, "a", &base, Protocol::OpenaiCompatible).await;
    let speak = || {
        gw.client()
            .post(format!("{gw}/v1/audio/speech"))
            .json(&json!({"model": "a", "input": "hello there", "voice": "alloy"}))
            .send()
    };
    unreachable_502(speak().await.unwrap()).await;

    let _b = serving(&g, "b").await;
    set_fallback(&g.state, "models", "a", Some("b")).await;
    let resp = speak().await.unwrap();
    answered_by(&resp, r#""b";reason=unreachable"#);
    assert_eq!(resp.text().await.unwrap(), "from b");
    handed_rows(&rows(&g, "a", 3).await[1..], "audio", "b", "unreachable");
}

/// A held local ASR row goes on to its fallback at resolve; along a chain,
/// a held row whose fallback is unreachable goes on to that one's own
/// (`hold`, then `unreachable`), and nothing is started.
#[tokio::test]
async fn a_held_asr_row_and_a_chain_of_two_are_answered_along_it() {
    let (g, gw) = world().await;
    g.audio("asr", "asr", GIB).await;
    lmgw_core::ops::hold_set(&g.state, true).await.unwrap();

    // Held, with no fallback: gpu_hold.
    let resp = transcribe(&gw, "audio/asr").await;
    assert_eq!(resp.status(), 503);
    let v: Value = resp.json().await.unwrap();
    assert_eq!(v["error"]["code"], "gpu_hold", "{v}");

    let _c = serving(&g, "c").await;
    set_fallback(&g.state, "audio_models", "asr", Some("c")).await;
    let resp = transcribe(&gw, "audio/asr").await;
    answered_by(&resp, r#""c";reason=hold"#);
    assert_eq!(said(resp).await, "from c");

    // asr (held) → a (unreachable) → c.
    let (base, _held) = refusing();
    upstream_alias(&g, "a", &base, Protocol::OpenaiCompatible).await;
    set_fallback(&g.state, "audio_models", "asr", Some("a")).await;
    set_fallback(&g.state, "models", "a", Some("c")).await;
    let resp = transcribe(&gw, "audio/asr").await;
    answered_by(&resp, r#""a";reason=hold, "c";reason=unreachable"#);
    assert_eq!(said(resp).await, "from c");
    // The attempt on `a` is its own row, reached on the hold.
    let all = rows(&g, "audio/asr", 4).await;
    let attempt = &all[2];
    assert_eq!(attempt.error_kind.as_deref(), Some("unreachable"));
    assert_eq!(attempt.fallback_reason.as_deref(), Some("hold"));
    assert_eq!(attempt.upstream_name.as_deref(), Some("platform-a"));
    assert_eq!(all[3].fallback_reason.as_deref(), Some("unreachable"));
    assert!(g.runs().is_empty(), "nothing started: {:?}", g.runs());
}

/// A loop the save check could not see (written straight to the rows) is
/// met at use: the request answers the last hop's error naming the loop,
/// and is never sent around it.
#[tokio::test]
async fn a_loop_of_unreachable_upstreams_ends_with_the_error() {
    let (g, gw) = world().await;
    let (base, _held) = refusing();
    upstream_alias(&g, "a", &base, Protocol::OpenaiCompatible).await;
    let (base2, _held2) = refusing();
    upstream_alias(&g, "b", &base2, Protocol::OpenaiCompatible).await;
    set_fallback(&g.state, "models", "a", Some("b")).await;
    set_fallback(&g.state, "models", "b", Some("a")).await;

    let v = unreachable_502_along(transcribe(&gw, "a").await).await;
    let msg = v["error"]["message"].as_str().unwrap();
    assert!(
        msg.contains("(fallback 'a' was already tried in this request: a → b → a)"),
        "{msg}"
    );
}

/// The `502` of a request that was handed on before it ended.
async fn unreachable_502_along(resp: reqwest::Response) -> Value {
    assert_eq!(resp.status(), 502);
    assert_eq!(h(&resp, "x-lmgw-fallback").as_deref(), Some("b"));
    let v: Value = resp.json().await.unwrap();
    assert_eq!(v["error"]["code"], "unreachable", "{v}");
    v
}
