-- Where a thread's title came from: 'derived' (its first message's first
-- line, which a new thread starts with), 'model' (the title its own model
-- wrote after the first reply) or 'user' (renamed by hand). Only a
-- 'derived' title is replaced by the model's. Every thread from before this
-- migration is 'user', so none of them is retitled.
ALTER TABLE chat_threads ADD COLUMN title_source TEXT NOT NULL DEFAULT 'user';
