-- A 'failed' reply's code and facts, as its turn's `error` frame carried
-- them: `turn_error_code` the frame's code (`context_length_exceeded`,
-- `model_start_failed`, `upstream_unreachable`, `gpu_hold`, …) and
-- `turn_error_facts` its facts as JSON (`chat_frames::TurnErrorFacts`), so a
-- reload words the row as the live turn did. NULL on every other row, and on
-- every row from before this migration.
ALTER TABLE chat_messages ADD COLUMN turn_error_code TEXT;
ALTER TABLE chat_messages ADD COLUMN turn_error_facts TEXT;
