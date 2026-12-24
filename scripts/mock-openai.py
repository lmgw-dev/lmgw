#!/usr/bin/env python3
"""Mock OpenAI-shaped (and llama-server-shaped) upstream: a JSON classifier,
a real SSE token stream, and the API-reference tester's compatibility routes.

Two shapes for `/chat/completions`, picked off the request body:

* **Classifier** (`response_format.json_schema` present, no `stream`) — what the
  classify stage of a `batch` agent sends: one non-streaming /chat/completions
  per row, answered as `{"category": <enum>}` by keyword so the review table
  looks like a real run. One row is deliberately left unmatched so the "needs
  attention" branch of the UI has something in it. The mail-labeler agent's
  enum output has exactly this shape, and so did the mail workflow it replaced.
* **Chat** (`stream: true`) — a genuine `text/event-stream` of one-token-ish
  chunks with a configurable per-chunk delay, which is what makes it usable for
  exercising anything that measures a live stream (the sidebar pulse's tok/s
  readout: STREAM_DELAY=0.05 lands around 20 tok/s). Without `stream` the same
  answer comes back as one JSON body.
* **Title** (no `stream`, the system message asked again as the last user
  message) — the question the Chat asks a conversation's own model after its
  first reply (`web/chat/model_title.rs`): answered with the first line with
  text of the first user message, so a drive finds a conversation by its first
  line, as a model that titles that way would name it.

* **Tool calls** (`TOOL_SCRIPT` set) — a request that carries `tools` is
  answered with the next scripted turn's tool calls (`finish_reason:
  tool_calls`), in order, one list per turn; a request whose last message has
  role `tool` is answered with the tool results echoed as text ("Tool result:
  <content>"). Both streamed (OpenAI `tool_calls` deltas) and not. When the
  script is used up, requests with `tools` fall through to the shapes above.
  Lets a live check drive a hosted MCP tool through a Chat turn or a bound
  realtime turn with no model.

More routes, matched on the request path (before the shapes above, which
never look at the path at all and would otherwise swallow them): `/tokenize`
and `/apply-template` answer in llama-server's own shape (api-docs design
§7.5) — this is what a `kind: llama_server` upstream row needs for the
`/api-reference` tester's `post_tokenize` and the count-tokens compat routes
to have something real to call. `/embeddings` and `/audio/speech` answer
OpenAI-shaped, for `post_v1_embeddings` and `post_v1_audio_speech`.
`/audio/transcriptions` answers `{"text": TRANSCRIPT}` whatever it hears, and
`GET /audio/voices` lists VOICES, so one mock is a whole realtime cascade
(chat, speech to text, text to speech) for a live check with no model
(scripts/webrtc-interop.sh).

Environment:
  MODE=slow          per-call delay so the live progress view can be caught mid-run
  MODE=down          500 everything, to exercise the failure banner
  DELAY=<s>          delay before a non-streaming answer (default 0)
  STREAM_DELAY=<s>   delay between streamed chunks (default 0.05 → ~20 tok/s)
  PREFILL_DELAY=<s>  delay before a streamed answer's first chunk, after its headers
                     (default 0): a model still reading its prompt, for the Chat's
                     prefill state (scripts/drive/chat-stream-return.json)
  STREAM_TOKENS=<n>  chunks in a streamed answer (default 80)
  STREAM_CODE=0      drop the fenced code block from the answer (default: keep)
  EMBED_DIMS=<n>     `/embeddings` answers deterministic hashed bag-of-words vectors
                     of n dimensions (L2-normalised: texts sharing words are close,
                     so a knowledge-base search finds the right file) instead of the
                     fixed 3-number vector — for driving the Knowledge page
                     (scripts/knowledge-setup.sh, scripts/drive/knowledge.json)
  TOOL_SCRIPT=<json> scripted tool calls: a JSON list of turns, each a list of
                     {"name": <tool>, "arguments": <object>} (an optional "id"
                     is honoured; "id": false sends the call without one, as
                     upstreams that number their calls leave it to the client).
                     Example, one call then one with two:
                     [[{"name":"echo","arguments":{"text":"hi"}}],
                      [{"name":"a","arguments":{}},{"name":"b","arguments":{}}]]
                     A turn is consumed by the next request that carries `tools`
                     and does not end in a tool result; the tool result then
                     comes back echoed as text. A turn may instead be
                     {"rounds": [<calls>, <calls>, ...]}: a tool loop, each
                     request that ends in tool results answered with the next
                     round's calls until the rounds are used up, then the echo.
                     TOOL_SCRIPT=@<path> reads the JSON from a file
  ECHO=1             streamed chat answers "Echo: <last user message>" instead of
                     the canned text; a trailing assistant message (a prefill,
                     as the Chat's Continue sends) is continued with "…and then
                     some more words." — for driving the Chat's message actions
                     (scripts/drive/chat-actions.json). A user message carrying a
                     `<context source="knowledge">` block (the Chat's knowledge
                     retrieval) is answered with the question plus citations
                     "[1]" and "[9]" (scripts/drive/chat-knowledge.json)

  SPEECH_WAV=<path>  `/audio/speech` answers this WAV (a real voice, for a check that
                     listens to the answer or measures its level) instead of 0.5 s
                     of silence
  TRANSCRIPT=<text>  what `/audio/transcriptions` hears (default "Hello there.")
  VOICES=<a,b>       the voices `GET /audio/voices` lists (default "alba")
  IMAGE_DELAY=<s>    delay before `/images/generations` and `/images/edits` answer
                     (default 0): long enough to see the Chat's live pane of an
                     image call (scripts/drive/chat-media.json)
  MODELS=<a,b>       the model ids `GET …/models` lists (default "triage"), in the catalog
                     shape of the protocol that asks: Gemini's for `/v1beta/models` or an
                     `x-goog-api-key`, Anthropic's for an `anthropic-version` header, else
                     OpenAI's; a query (`?limit=`, `?output_modalities=`) is ignored. So one
                     mock answers every upstream row of a dev copy (scripts/dev-copy.sh copy
                     points them all at its port + 100)
  REQUEST_LOG=<path> append one line per request: time, method, path, status and the
                     shape a models list was answered in (never headers, keys or bodies)

`/images/generations` and `/images/edits` answer OpenAI-shaped with one PNG as
`b64_json` (or the request's `n`), a gradient of the asked `size` (at most
256 px a side, the aspect kept) whose hue moves with every picture, so a re-roll
looks different from its source.

Usage: mock-openai.py <port>
"""
import base64
import io
import itertools
import json
import os
import re
import sys
import threading
import time
import wave
import zlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

MODE = os.environ.get("MODE", "normal")
DELAY = float(os.environ.get("DELAY", "0"))
STREAM_DELAY = float(os.environ.get("STREAM_DELAY", "0.05"))
PREFILL_DELAY = float(os.environ.get("PREFILL_DELAY", "0"))
STREAM_TOKENS = int(os.environ.get("STREAM_TOKENS", "80"))
STREAM_CODE = os.environ.get("STREAM_CODE", "1") != "0"
ECHO = os.environ.get("ECHO", "0") == "1"
EMBED_DIMS = int(os.environ.get("EMBED_DIMS", "0"))
SPEECH_WAV = os.environ.get("SPEECH_WAV", "")
TRANSCRIPT = os.environ.get("TRANSCRIPT", "Hello there.")
VOICES = [v.strip() for v in os.environ.get("VOICES", "alba").split(",") if v.strip()]
IMAGE_DELAY = float(os.environ.get("IMAGE_DELAY", "0"))
MODELS = [m.strip() for m in os.environ.get("MODELS", "triage").split(",") if m.strip()] or ["triage"]
REQUEST_LOG = os.environ.get("REQUEST_LOG", "")
LOG_LOCK = threading.Lock()
IMAGE_COUNT = itertools.count()


def load_tool_script():
    raw = os.environ.get("TOOL_SCRIPT", "").strip()
    if raw.startswith("@"):
        with open(raw[1:]) as f:
            raw = f.read()
    turns = json.loads(raw) if raw else []
    calls = lambda r: isinstance(r, list) and all(isinstance(c, dict) and "name" in c for c in r)
    if not isinstance(turns, list) or not all(
        calls(t) or (isinstance(t, dict) and isinstance(t.get("rounds"), list)
                     and t["rounds"] and all(calls(r) for r in t["rounds"]))
        for t in turns
    ):
        sys.exit("TOOL_SCRIPT must be a JSON list of turns, each a list of {name, arguments} "
                 "or {\"rounds\": [lists of them]}")
    return [t["rounds"] if isinstance(t, dict) else [t] for t in turns]


TOOL_TURNS = load_tool_script()  # each turn as its rounds
TOOL_LOCK = threading.Lock()
TOOL_NEXT = [0]  # index of the next unused turn
TOOL_ROUNDS = []  # the latest turn's rounds not answered yet, with their names

# Matched against the mail's own text only — deliberately narrow keys, so the
# List-Unsubscribe header every mail carries does not turn everything into a
# newsletter.
RULES = [
    ("Receipts", ["receipt", "order #"]),
    ("Finance", ["invoice", "amount due"]),
    ("Travel", ["flight", "booking bx"]),
    ("Promotions", ["% off", "half price", "weekend sale"]),
    ("Personal", ["dinner", "board game"]),
    ("Work", ["sprint"]),
    ("Newsletter", ["digest", "stories you missed"]),
    # only reachable once the user widens the taxonomy in the re-run control
    ("Automated", ["no further detail", "ref 88121"]),
]

# Filler for the chat answer. Deliberately prose-shaped and varied so a
# streamed reply looks like a model wrote it and markdown rendering has
# something to chew on.
SENTENCES = [
    "A gateway is only as observable as its slowest path, so the readout you are"
    " watching is fed by the same relay that carries these words.",
    "Every chunk below leaves this mock upstream on a fixed delay, which makes"
    " the resulting rate predictable rather than merely plausible.",
    "Nothing here is generated; it is canned text, metered out one piece at a"
    " time so the transport behaves exactly like a real completion.",
    "If the number under the sidebar tracks the configured delay, the measurement"
    " is honest end to end.",
    "The point of a mock is to be boring in every dimension except the one under"
    " test.",
]

CODE_BLOCK = """

```rust
fn tokens_per_second(counted: u64, window: Duration) -> f64 {
    counted as f64 / window.as_secs_f64()
}
```

"""


def classify(text, allowed):
    low = text.lower()
    for cat, keys in RULES:
        if cat in allowed and any(k in low for k in keys):
            return cat
    return "Other"


def fake_tokenize(content, add_special):
    """llama-server's `/tokenize` shape (api-docs design §7.5): one id per
    whitespace word, `crc32(word) % 50000` so the same word always gets the
    same id — real enough for a UI check that counts tokens, not their
    values. `content` may be a string or, per llama.cpp, a mixed array of
    strings and already-tokenized ids; an int entry is passed through as its
    own id (nothing left to tokenize). `id` 1 (a stand-in BOS id) is
    prepended when `add_special` is set, paired with the piece `"<s>"`.
    Returns `(ids, pieces)`, same length, zipped by the caller into whichever
    of the two response shapes `with_pieces` asked for.
    """
    parts = content if isinstance(content, list) else [content]
    ids, pieces = [], []
    for part in parts:
        if isinstance(part, int):
            ids.append(part)
            pieces.append(f"[{part}]")
        else:
            for word in str(part).split():
                ids.append(zlib.crc32(word.encode()) % 50000)
                pieces.append(word)
    if add_special:
        ids.insert(0, 1)
        pieces.insert(0, "<s>")
    return ids, pieces


def fake_embedding(text, dims):
    """Hashed bag of words: each lower-cased word adds 1 to bucket
    `crc32(word) % dims`, then the vector is L2-normalised. Deterministic, and
    two texts that share words have a high cosine — enough for a retrieval UI
    check with no GPU."""
    v = [0.0] * dims
    for word in re.findall(r"\w+", str(text).lower()):
        v[zlib.crc32(word.encode()) % dims] += 1.0
    norm = sum(x * x for x in v) ** 0.5 or 1.0
    return [x / norm for x in v]


def fake_prompt(messages):
    """llama-server's `/apply-template` shape (api-docs design §7.5): one
    `"role: content"` line per message — not a real chat template, but
    enough to prove the count-tokens compat route rendered *something*
    through this call rather than skipping it."""
    lines = []
    for m in messages:
        content = m.get("content", "")
        if isinstance(content, list):
            content = "".join(p.get("text", "") for p in content if isinstance(p, dict))
        lines.append(f"{m.get('role', '')}: {content}")
    return "\n".join(lines)


def silent_wav(seconds=0.5, rate=16000):
    """0.5 s of 16 kHz mono 16-bit silence, real WAV bytes (stdlib `wave`,
    no synthesis library needed) — enough for `<audio>` to accept it and
    `post_v1_audio_speech`'s response classification (§6.7) to see `audio/*`."""
    buf = io.BytesIO()
    with wave.open(buf, "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(rate)
        w.writeframes(b"\x00\x00" * int(seconds * rate))
    return buf.getvalue()


def gradient_png(width, height, shift):
    """A `width`×`height` RGB PNG (stdlib zlib, no imaging library): a
    diagonal gradient whose colours move with `shift`."""
    rows = bytearray()
    for y in range(height):
        rows.append(0)  # filter: none
        for x in range(width):
            t = (x + y) / max(1, width + height - 2)
            rows += bytes((int(40 + 180 * t + 60 * shift) % 256,
                           int(90 + 120 * (1 - t) + 37 * shift) % 256,
                           int(160 + 80 * t + 23 * shift) % 256))

    def chunk(kind, data):
        body = kind + data
        return len(data).to_bytes(4, "big") + body + zlib.crc32(body).to_bytes(4, "big")

    ihdr = width.to_bytes(4, "big") + height.to_bytes(4, "big") + bytes((8, 2, 0, 0, 0))
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr)
            + chunk(b"IDAT", zlib.compress(bytes(rows), 6)) + chunk(b"IEND", b""))


def image_size(size):
    """The asked `WxH`, scaled down to at most 256 px a side."""
    try:
        w, h = (int(v) for v in str(size).lower().split("x", 1))
    except ValueError:
        w, h = 256, 256
    scale = min(1.0, 256 / max(w, h, 1))
    return max(1, round(w * scale)), max(1, round(h * scale))


def answer_pieces(n):
    """`n` chunk-sized pieces of a canned answer (word + trailing space).

    llama-server streams one chunk per token; splitting on words is the closest
    a mock gets to that without a tokenizer, and it keeps the arithmetic
    obvious: n pieces at STREAM_DELAY apart is n/STREAM_DELAY tokens/second.
    """
    parts = ["Streaming from the mock upstream.\n\n"]
    if STREAM_CODE:
        parts.append(CODE_BLOCK)
    parts.extend(itertools.islice(itertools.cycle(SENTENCES), n))
    text = " ".join(parts)
    return re.findall(r"\S+\s*", text)[:n]


def message_text(m):
    content = m.get("content", "")
    if isinstance(content, list):
        content = "".join(p.get("text", "") for p in content if isinstance(p, dict))
    return content


def echo_pieces(messages):
    """ECHO=1: what the last user message said, or — after a trailing assistant
    message — a continuation of it."""
    if messages and messages[-1].get("role") == "assistant":
        return re.findall(r"\S+\s*", "…and then some more words.")
    last = next((message_text(m) for m in reversed(messages) if m.get("role") == "user"), "")
    if '<context source="knowledge"' in last:
        # A Chat turn with retrieved excerpts (auto mode): answer the question
        # and cite the first excerpt, plus one number that has no excerpt, so
        # the citation badges and the "out of range stays text" rule both show.
        last = last.rsplit("</context>", 1)[-1].strip()
        return re.findall(r"\S+\s*", f"Echo: {last} (from the notes [1], and [9]; `code[1]` stays)")
    return re.findall(r"\S+\s*", f"Echo: {last}")


def title_answer(messages):
    """The Chat's title question (its system message asked again as the last
    user message): the first user message's first line with text, else None."""
    if len(messages) < 3 or messages[0].get("role") != "system":
        return None
    if messages[-1].get("role") != "user" or message_text(messages[-1]) != message_text(messages[0]):
        return None
    first = next((message_text(m) for m in messages[1:-1] if m.get("role") == "user"), "")
    return next((line.strip() for line in first.splitlines() if line.strip()), "")


def trailing_tool_results(messages):
    """Contents of the tool messages ending the conversation, or None."""
    out = []
    for m in reversed(messages):
        if m.get("role") != "tool":
            break
        out.append(message_text(m))
    return list(reversed(out)) or None


def tool_calls_wire(calls, turn):
    """One scripted turn as OpenAI `tool_calls` entries (arguments as a JSON string)."""
    out = []
    for i, c in enumerate(calls):
        args = c.get("arguments", {})
        out.append({
            "index": i,
            "id": None if c.get("id") is False else (c.get("id") or f"call_mock_{turn}_{i}"),
            "type": "function",
            "function": {
                "name": c["name"],
                "arguments": args if isinstance(args, str) else json.dumps(args),
            },
        })
    return out


class Handler(BaseHTTPRequestHandler):
    # Chunked framing, so a streamed answer is delimited by the protocol rather
    # than by closing the socket — the client sees the same shape a real
    # upstream sends.
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):
        pass

    def log_request(self, code="-", size="-"):
        # One line per request in REQUEST_LOG (method, path, status, the catalog shape a models
        # list was answered in); headers, keys and bodies are never written.
        # One handler serves every request of a kept-alive connection: the shape is this one's.
        dialect = self.__dict__.pop("dialect", None)
        if REQUEST_LOG:
            line = f"{time.strftime('%H:%M:%S')} {self.command} {self.path} {code}"
            if dialect:
                line += f" {dialect}"
            with LOG_LOCK, open(REQUEST_LOG, "a") as f:
                f.write(line + "\n")

    def _json(self, code, body):
        raw = json.dumps(body).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def _binary(self, code, content_type, data):
        self.send_response(code)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def _chunk(self, data):
        self.wfile.write(b"%x\r\n" % len(data) + data + b"\r\n")
        self.wfile.flush()

    def _sse(self, obj):
        self._chunk(b"data: " + json.dumps(obj).encode() + b"\n\n")

    def do_GET(self):
        if self.path.split("?", 1)[0].endswith("/audio/voices"):
            self._json(200, {"voices": VOICES})
        elif self.path.split("?", 1)[0].endswith("/models"):
            self._json(200, self.models_list())
        else:
            self._json(404, {"error": {"message": "not found"}})

    def models_list(self):
        """MODELS in the catalog shape of the protocol that asked: Gemini's (`/v1beta/models` or
        an `x-goog-api-key`), Anthropic's (an `anthropic-version` header), else OpenAI's."""
        path = self.path.split("?", 1)[0]
        if path.endswith("/v1beta/models") or self.headers.get("x-goog-api-key"):
            self.dialect = "gemini"
            return {"models": [{"name": f"models/{m}", "displayName": m, "inputTokenLimit": 32768,
                                "outputTokenLimit": 8192,
                                "supportedGenerationMethods": ["generateContent"]} for m in MODELS]}
        if self.headers.get("anthropic-version"):
            self.dialect = "anthropic"
            return {"data": [{"id": m, "type": "model", "display_name": m,
                              "created_at": "2026-01-01T00:00:00Z"} for m in MODELS],
                    "has_more": False, "first_id": MODELS[0], "last_id": MODELS[-1]}
        self.dialect = "openai"
        return {"object": "list", "data": [{"id": m, "object": "model"} for m in MODELS]}

    # --- api-reference tester compat routes (api-docs design §7.5) --------
    # Matched on the path, ahead of the classifier/chat shapes below, which
    # never look at the path and would otherwise treat any of these bodies
    # as a chat completion.

    def tokenize(self, req):
        ids, pieces = fake_tokenize(req.get("content", ""), bool(req.get("add_special")))
        tokens = [{"id": i, "piece": p} for i, p in zip(ids, pieces)] if req.get("with_pieces") else ids
        self._json(200, {"tokens": tokens})

    def apply_template(self, req):
        self._json(200, {"prompt": fake_prompt(req.get("messages", []))})

    def embeddings(self, req):
        inp = req.get("input", "")
        items = inp if isinstance(inp, list) else [inp]
        data = [{"object": "embedding", "index": i,
                 "embedding": fake_embedding(t, EMBED_DIMS) if EMBED_DIMS else [0.1, 0.2, 0.3]}
                for i, t in enumerate(items)]
        self._json(200, {
            "object": "list",
            "data": data,
            "model": req.get("model", "triage"),
            "usage": {"prompt_tokens": len(items), "total_tokens": len(items)},
        })

    def audio_speech(self, req):
        if SPEECH_WAV:
            with open(SPEECH_WAV, "rb") as f:
                self._binary(200, "audio/wav", f.read())
        else:
            self._binary(200, "audio/wav", silent_wav())

    def images(self, req):
        if IMAGE_DELAY:
            time.sleep(IMAGE_DELAY)
        w, h = image_size(req.get("size", "256x256"))
        data = [{"b64_json": base64.b64encode(gradient_png(w, h, next(IMAGE_COUNT))).decode()}
                for _ in range(max(1, int(req.get("n") or 1)))]
        self._json(200, {"created": int(time.time()), "data": data})

    def do_POST(self):
        n = int(self.headers.get("Content-Length", 0))
        raw = self.rfile.read(n) or b"{}"
        path = self.path.split("?", 1)[0]

        # A multipart upload, not JSON: answered before the body is parsed.
        if path.endswith("/audio/transcriptions"):
            self._json(200, {"text": TRANSCRIPT})
            return
        if path.endswith("/images/edits"):
            size = re.search(rb'name="size"\r\n\r\n([0-9]+x[0-9]+)', raw)
            self.images({"size": size.group(1).decode() if size else "256x256"})
            return
        if path.endswith("/images/generations"):
            self.images(json.loads(raw))
            return

        routes = {
            "/tokenize": self.tokenize,
            "/apply-template": self.apply_template,
            "/embeddings": self.embeddings,
            "/audio/speech": self.audio_speech,
        }
        route = next((fn for suffix, fn in routes.items() if path.endswith(suffix)), None)
        if route:
            route(json.loads(raw))
            return

        req = json.loads(raw)

        if MODE == "down":
            body = b"proxy error: Could not establish connection"
            self.send_response(500)
            self.send_header("Content-Type", "text/plain")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return

        scripted = self.scripted_tools(req)
        if scripted is not None:
            kind, payload = scripted
            if req.get("stream"):
                self.stream_chat(req, pieces=payload if kind == "text" else None,
                                 tool_calls=payload if kind == "calls" else None)
            else:
                self.complete_scripted(req, kind, payload)
            return

        if req.get("stream"):
            self.stream_chat(req)
            return

        if DELAY:
            time.sleep(DELAY)
        title = title_answer(req.get("messages", []))
        if title is not None:
            self._json(200, {
                "id": "chatcmpl-mock",
                "object": "chat.completion",
                "model": req.get("model", "triage"),
                "choices": [{
                    "index": 0,
                    "finish_reason": "stop",
                    "message": {"role": "assistant", "content": title},
                }],
                "usage": {"prompt_tokens": 60, "completion_tokens": 6, "total_tokens": 66},
            })
            return
        schema = req.get("response_format", {}).get("json_schema", {})
        if schema:
            user = "".join(
                m.get("content", "") for m in req.get("messages", []) if m.get("role") == "user"
            )
            allowed = schema.get("schema", {}).get("properties", {}).get("category", {}).get(
                "enum", []
            )
            content = json.dumps({"category": classify(user, allowed)})
            completion_tokens = 6
        else:
            pieces = answer_pieces(STREAM_TOKENS)
            content = "".join(pieces)
            completion_tokens = len(pieces)
        self._json(200, {
            "id": "chatcmpl-mock",
            "object": "chat.completion",
            "model": req.get("model", "triage"),
            "choices": [{
                "index": 0,
                "finish_reason": "stop",
                "message": {"role": "assistant", "content": content},
            }],
            "usage": {
                "prompt_tokens": 420,
                "completion_tokens": completion_tokens,
                "total_tokens": 420 + completion_tokens,
            },
        })

    def scripted_tools(self, req):
        """("text", pieces) for a request ending in tool results, ("calls",
        wire entries) for the next scripted turn, None when the tool mode does
        not apply (no TOOL_SCRIPT, no `tools`, script used up)."""
        if not TOOL_TURNS:
            return None
        results = trailing_tool_results(req.get("messages", []))
        if results is not None:
            with TOOL_LOCK:
                nxt = TOOL_ROUNDS.pop(0) if TOOL_ROUNDS else None
            if nxt is not None:
                return "calls", tool_calls_wire(*nxt)
            return "text", re.findall(r"\S+\s*", "Tool result: " + "\n".join(results))
        if not req.get("tools"):
            return None
        with TOOL_LOCK:
            turn = TOOL_NEXT[0]
            if turn >= len(TOOL_TURNS):
                return None
            TOOL_NEXT[0] += 1
            rounds = TOOL_TURNS[turn]
            TOOL_ROUNDS[:] = [(r, f"{turn}r{n}") for n, r in enumerate(rounds[1:], 1)]
        return "calls", tool_calls_wire(rounds[0], turn)

    def complete_scripted(self, req, kind, payload):
        if DELAY:
            time.sleep(DELAY)
        msg = {"role": "assistant", "content": "".join(payload) if kind == "text" else None}
        if kind == "calls":
            msg["tool_calls"] = [{k: v for k, v in c.items() if k != "index" and v is not None}
                                 for c in payload]
        self._json(200, {
            "id": "chatcmpl-mock",
            "object": "chat.completion",
            "model": req.get("model", "triage"),
            "choices": [{
                "index": 0,
                "finish_reason": "stop" if kind == "text" else "tool_calls",
                "message": msg,
            }],
            "usage": {"prompt_tokens": 420, "completion_tokens": 8, "total_tokens": 428},
        })

    def stream_chat(self, req, pieces=None, tool_calls=None):
        model = req.get("model", "triage")
        include_usage = bool(req.get("stream_options", {}).get("include_usage"))
        if pieces is None:
            pieces = [] if tool_calls else (
                echo_pieces(req.get("messages", [])) if ECHO else answer_pieces(STREAM_TOKENS))

        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Cache-Control", "no-cache")
        self.send_header("Transfer-Encoding", "chunked")
        self.end_headers()

        def frame(delta, finish=None, usage=None):
            out = {
                "id": "chatcmpl-mock",
                "object": "chat.completion.chunk",
                "model": model,
                "choices": [] if usage else [
                    {"index": 0, "delta": delta, "finish_reason": finish}
                ],
            }
            if usage:
                out["usage"] = usage
            return out

        try:
            if PREFILL_DELAY:
                self.wfile.flush()
                time.sleep(PREFILL_DELAY)
            self._sse(frame({"role": "assistant", "content": ""}))
            for piece in pieces:
                if STREAM_DELAY:
                    time.sleep(STREAM_DELAY)
                self._sse(frame({"content": piece}))
            for c in tool_calls or []:
                # OpenAI shape: name + id first, then the arguments in fragments.
                if STREAM_DELAY:
                    time.sleep(STREAM_DELAY)
                fn = c["function"]
                head = {"index": c["index"], "id": c["id"], "type": "function",
                        "function": {"name": fn["name"], "arguments": ""}}
                if c["id"] is None:
                    del head["id"]
                self._sse(frame({"tool_calls": [head]}))
                args = fn["arguments"]
                half = max(1, len(args) // 2)
                for frag in (args[:half], args[half:]):
                    if frag:
                        self._sse(frame({"tool_calls": [{
                            "index": c["index"], "function": {"arguments": frag}}]}))
            self._sse(frame({}, finish="tool_calls" if tool_calls else "stop"))
            if include_usage:
                self._sse(frame({}, usage={
                    "prompt_tokens": 420,
                    "completion_tokens": len(pieces),
                    "total_tokens": 420 + len(pieces),
                }))
            self._chunk(b"data: [DONE]\n\n")
            self.wfile.write(b"0\r\n\r\n")
            self.wfile.flush()
        except (BrokenPipeError, ConnectionResetError):
            pass  # client hit Stop / went away mid-stream


port = int(sys.argv[1])
print(
    f"mock-openai on 127.0.0.1:{port} (mode={MODE}, delay={DELAY}, "
    f"stream_delay={STREAM_DELAY}, stream_tokens={STREAM_TOKENS})",
    flush=True,
)
ThreadingHTTPServer(("127.0.0.1", port), Handler).serve_forever()
