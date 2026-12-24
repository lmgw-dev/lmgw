-- The stored Chat thread a request was a turn of (its own request, a tool
-- round, a regenerate, a continue), so a Traffic row can open its
-- conversation. NULL for a temporary thread's turn, for every other caller
-- and for every row from before this migration. No index: it is read per
-- row, never searched by.
ALTER TABLE request_logs ADD COLUMN chat_thread_id INTEGER;
