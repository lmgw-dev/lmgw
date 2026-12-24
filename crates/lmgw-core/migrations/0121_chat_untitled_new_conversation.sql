-- A conversation with no title yet is called "New conversation" now: the
-- stored ones still called "New chat" follow. (The column's DEFAULT stays
-- as 0009 wrote it; every insert names its title.)
UPDATE chat_threads SET title = 'New conversation' WHERE title = 'New chat';
