//! RED from the client (calls design §5.2): lmgw's answer lists RED ahead
//! of Opus, so a client that offers RED sends every frame wrapped with the
//! one before, and a single lost packet is recovered from the next one's
//! redundancy before lmgw sees a gap. The same loss from a client without
//! RED is a gap.

use lmgw_core::realtime::calls::{CallEvent, Calls};

use super::{call_event, calls_on, connect, ip, offer, Client, FRAME_TICKS, LO4};

/// Six frames from a client that offers RED or not, the third lost on the
/// way: what lmgw heard up to the sixth, each frame's payload's first byte,
/// its RTP time in frames from the first and whether it came on without a
/// gap.
async fn heard(calls: &Calls, red: bool) -> Vec<(u8, u64, bool)> {
    let (mut c, sdp) = if red {
        Client::with_red(ip(LO4)).await
    } else {
        Client::new(ip(LO4)).await
    };
    let answered = calls.offer(offer(sdp, LO4)).await.unwrap();
    assert_eq!(
        answered.sdp.contains("red/48000/2"),
        red,
        "RED is answered when offered: {}",
        answered.sdp
    );
    c.accept(&answered.sdp);
    let mut h = answered.handle;
    connect(&mut c, &mut h).await;
    for k in 0..6u8 {
        if k == 2 {
            c.lose_next_rtp(1);
        }
        c.send_frame_now(&[k; 40]);
    }
    let mut frames = Vec::new();
    let mut first = None;
    loop {
        let f = call_event(&mut c, &mut h.events, "the client's audio", |e| match e {
            CallEvent::Audio(f) => Some(f),
            _ => None,
        })
        .await;
        let zero = *first.get_or_insert(f.rtp_time);
        frames.push((
            f.payload[0],
            (f.rtp_time - zero) / FRAME_TICKS,
            f.contiguous,
        ));
        if f.payload[0] == 5 {
            return frames;
        }
    }
}

#[tokio::test]
async fn a_packet_a_red_sending_client_lost_is_recovered_from_the_next() {
    let calls = calls_on("127.0.0.1:0").await;
    let frames = heard(&calls, true).await;
    let all: Vec<(u8, u64, bool)> = (0..6u8).map(|k| (k, k as u64, true)).collect();
    assert_eq!(frames, all, "every frame, in order, without a gap");
}

#[tokio::test]
async fn the_same_loss_without_red_is_a_gap() {
    let calls = calls_on("127.0.0.1:0").await;
    let frames = heard(&calls, false).await;
    let payloads: Vec<u8> = frames.iter().map(|f| f.0).collect();
    assert_eq!(payloads, [0, 1, 3, 4, 5], "{frames:?}");
    assert_eq!(frames[2], (3, 3, false), "frame 3 comes on after the gap");
}
