-- A made-up index as Mail keeps one (macOS 27, `Library/Mail/V10`), with the
-- columns that the reader uses. `MINE` is an account with a mailbox for each thing,
-- `GMAIL` one that keeps all in one mailbox and has labels, and `OTHERS` one that the
-- user doesn't pick.
CREATE TABLE mailboxes (ROWID INTEGER PRIMARY KEY AUTOINCREMENT, url TEXT COLLATE BINARY NOT NULL, source INTEGER, UNIQUE(url) ON CONFLICT ABORT);
CREATE TABLE messages (ROWID INTEGER PRIMARY KEY AUTOINCREMENT, message_id INTEGER NOT NULL DEFAULT 0, global_message_id INTEGER NOT NULL, sender INTEGER, subject_prefix TEXT COLLATE BINARY, subject INTEGER NOT NULL, summary INTEGER, date_sent INTEGER, date_received INTEGER, mailbox INTEGER NOT NULL, flags INTEGER NOT NULL DEFAULT 0, read INTEGER NOT NULL DEFAULT 0, deleted INTEGER NOT NULL DEFAULT 0, conversation_id INTEGER NOT NULL DEFAULT 0);
CREATE TABLE labels (message_id INTEGER, mailbox_id INTEGER, PRIMARY KEY(message_id, mailbox_id)) WITHOUT ROWID;
CREATE TABLE message_global_data (ROWID INTEGER PRIMARY KEY AUTOINCREMENT, message_id INTEGER, message_id_header TEXT COLLATE BINARY);
CREATE TABLE subjects (ROWID INTEGER PRIMARY KEY AUTOINCREMENT, subject TEXT COLLATE RTRIM NOT NULL);
CREATE TABLE summaries (ROWID INTEGER PRIMARY KEY AUTOINCREMENT, summary TEXT COLLATE RTRIM NOT NULL);
CREATE TABLE addresses (ROWID INTEGER PRIMARY KEY AUTOINCREMENT, address TEXT COLLATE NOCASE NOT NULL, comment TEXT COLLATE BINARY NOT NULL);
INSERT INTO mailboxes VALUES (1,'imap://MINE/INBOX',NULL),(2,'imap://MINE/Sent%20Messages/2027',NULL),(3,'imap://MINE/Junk',NULL),(4,'imap://OTHERS/INBOX',NULL),(5,'imap://MINE/Archive/2027',NULL),(6,'imap://MINE/Papierkorb/Old',NULL),
 (7,'imap://GMAIL/%5BGmail%5D/All%20Mail',NULL),(8,'imap://GMAIL/INBOX',7),(9,'imap://GMAIL/%5BGmail%5D/Sent%20Mail',7);
INSERT INTO addresses VALUES (1,'office@school.example','The School'),(2,'Me@example.com','Me'),(3,'dana@example.com','Dana'),(4,'me@gmail.example','Me');
INSERT INTO subjects VALUES (1,'Trip form'),(2,'Lesson'),(3,'LEFT OUT'),(4,'NOT-MINE'),(5,'No id A'),(6,'No id B'),(7,'Question'),(8,'Shared');
INSERT INTO summaries VALUES (1,'Please send the form by Wednesday.');
INSERT INTO message_global_data VALUES (1,11,'<trip+1@school.example>'),(2,12,'<lesson@example.com>'),(3,13,'<w@x>'),(4,14,'<o@x>'),(5,0,NULL),(6,16,'<re@example.com>'),(7,17,'<q@x>'),(8,18,'<shared@x>');
-- 2027-01-05 is from 1799107200 in UTC.
INSERT INTO messages (ROWID,message_id,global_message_id,sender,subject_prefix,subject,summary,date_sent,date_received,mailbox,flags,read,deleted,conversation_id) VALUES
 -- One in two mailboxes, whose first copy has no file; the user answered neither.
 (123456,11,1,1,NULL,1,1,1799150400,1799150400,1,0,0,0,7),
 (7,11,1,1,NULL,1,1,1799150400,1799150400,5,0,0,0,7),
 -- Answered by an email in Sent.
 (8,12,2,3,'Re: ',2,NULL,1799154000,1799154000,1,0,1,0,9),
 (9,16,6,2,'Re: ',2,NULL,1799157600,1799157600,2,0,1,0,9),
 -- Junk, trash, a deleted one, one from the user to themself, and another account's.
 (10,13,3,1,NULL,3,NULL,1799154000,1799154000,3,0,0,0,0),
 (14,13,3,1,NULL,3,NULL,1799154000,1799154000,6,0,0,0,0),
 (13,13,3,1,NULL,3,NULL,1799154000,1799154000,1,0,0,1,0),
 (15,13,3,2,NULL,3,NULL,1799154000,1799154000,1,0,0,0,0),
 (11,14,4,1,NULL,4,NULL,1799154000,1799154000,4,0,0,0,0),
 -- Two without an id of their own aren't copies of each other.
 (16,0,5,1,NULL,5,NULL,1799160000,1799160000,1,0,0,0,0),
 (17,0,5,1,NULL,6,NULL,1799160060,1799160060,1,0,0,0,0),
 -- Of the picked account, but only the other account has the file.
 (18,18,8,1,NULL,8,NULL,1799163600,1799163600,1,4,0,0,0),
 (19,18,8,1,NULL,8,NULL,1799163600,1799163600,4,0,0,0,0),
 -- Gmail's: a question, and the user's answer.
 (20,17,7,3,NULL,7,NULL,1799154000,1799154000,7,0,0,0,20),
 (21,19,3,4,'Re: ',7,NULL,1799157600,1799157600,7,0,0,0,20),
 -- The last minute of January 10 in Chicago, and the first of the 11th.
 (22,20,3,1,NULL,1,NULL,1799647140,1799647140,1,0,0,0,0),
 (23,21,3,1,NULL,1,NULL,1799647200,1799647200,1,0,0,0,0);
INSERT INTO labels VALUES (20,8),(21,9);
