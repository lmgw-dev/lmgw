-- What each chat row's llama-server last said about its chat template in
-- `GET /props` (model-capabilities design §3.7, 2026-11-24): the
-- `chat_template_caps` booleans, the effort levels the template took and
-- refused, and the build that said so, as JSON (`said`). `/v1/models`
-- publishes a row's tool calls and reasoning levels from it while the model
-- is not running, so the answer does not change when its container stops,
-- nor when lmgw starts again.
--
-- `key` names what the answer belongs to (`llama_facts::template_key`: the
-- chat template in effect, the image and the row's own arguments); a row
-- whose key has changed keeps the line until its next start replaces it and
-- is published from its template's text meanwhile. One line per model id;
-- `said_at` is Unix seconds. A row's line goes with the row, and with its
-- old id when the row is renamed (the triggers below).
CREATE TABLE llama_template_said (
    model_id TEXT    PRIMARY KEY NOT NULL,
    key      TEXT    NOT NULL,
    said     TEXT    NOT NULL,
    said_at  INTEGER NOT NULL
);

CREATE TRIGGER local_models_template_said_gone AFTER DELETE ON local_models
BEGIN
    DELETE FROM llama_template_said WHERE model_id = OLD.model_id;
END;

CREATE TRIGGER local_models_template_said_renamed AFTER UPDATE OF model_id ON local_models
    WHEN OLD.model_id <> NEW.model_id
BEGIN
    DELETE FROM llama_template_said WHERE model_id = OLD.model_id;
END;
