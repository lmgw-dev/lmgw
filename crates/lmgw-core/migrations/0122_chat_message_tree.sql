-- A conversation is a tree of messages: `parent_id` is the message before
-- this one in its line (NULL for a thread's first message), and `chosen`
-- says which of a message's children the conversation follows (1) or keeps
-- aside (0). Children of one message are the answers given to it again
-- (Regenerate keeps the earlier one); exactly one of them is chosen. The
-- chosen line is read from the first message, at each step the chosen
-- child.
--
-- Every stored message gets the message before it in its thread by id
-- order, which is the order a thread was read in up to here, so every
-- thread reads as it did; all of them are chosen. Run by the migrator in
-- one transaction.
ALTER TABLE chat_messages ADD COLUMN parent_id INTEGER;
ALTER TABLE chat_messages ADD COLUMN chosen INTEGER NOT NULL DEFAULT 1;

UPDATE chat_messages
   SET parent_id = prev.parent
  FROM (SELECT id,
               LAG(id) OVER (PARTITION BY thread_id ORDER BY id) AS parent
          FROM chat_messages) AS prev
 WHERE prev.id = chat_messages.id
   AND prev.parent IS NOT NULL;

CREATE INDEX idx_chat_messages_parent ON chat_messages(thread_id, parent_id);
