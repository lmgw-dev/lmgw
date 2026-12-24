-- How a reply ended when it was not the model's whole answer: 'stopped'
-- (its reader stopped it), 'length' (the output limit or the context ran
-- out), 'failed' (refused or failed before any answer came; such a row holds
-- no text and is left out of what later turns send the model) or 'cut' (the
-- upstream's stream ended without its finish, or broke part way). NULL for a
-- whole answer, for every other role, and for every row from before this
-- migration. `turn_error` is what went wrong, in a sentence, for 'failed'
-- and 'cut'; NULL otherwise.
ALTER TABLE chat_messages ADD COLUMN turn_end TEXT;
ALTER TABLE chat_messages ADD COLUMN turn_error TEXT;
