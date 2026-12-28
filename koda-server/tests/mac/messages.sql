-- A made-up store as Messages keeps one (macOS 27), with the columns that the reader
-- uses. Dates count from 2001 in billionths of a second; 2026-01-05 12:00 UTC is
-- 789307200 seconds on.
CREATE TABLE chat (ROWID INTEGER PRIMARY KEY AUTOINCREMENT, style INTEGER, chat_identifier TEXT, display_name TEXT, is_filtered INTEGER);
CREATE TABLE handle (ROWID INTEGER PRIMARY KEY AUTOINCREMENT UNIQUE, id TEXT NOT NULL);
CREATE TABLE message (ROWID INTEGER PRIMARY KEY AUTOINCREMENT, text TEXT, attributedBody BLOB, handle_id INTEGER DEFAULT 0, date INTEGER, is_from_me INTEGER DEFAULT 0, item_type INTEGER DEFAULT 0, associated_message_type INTEGER DEFAULT 0, is_spam INTEGER DEFAULT 0, date_retracted INTEGER, error INTEGER DEFAULT 0, date_edited INTEGER, is_read INTEGER DEFAULT 0, guid TEXT, associated_message_guid TEXT, associated_message_emoji TEXT);
CREATE TABLE chat_message_join (chat_id INTEGER, message_id INTEGER, PRIMARY KEY (chat_id, message_id));
CREATE TABLE chat_handle_join (chat_id INTEGER, handle_id INTEGER);
CREATE TABLE message_attachment_join (message_id INTEGER, attachment_id INTEGER);
-- Dana by number and by address, Sam, a stranger whose number ends as Dana's does, and
-- Claire in France.
INSERT INTO handle VALUES (1,'+15551234567'),(2,'sam@example.com'),(3,'+8615551234567'),(4,'dana@example.com'),(5,'+33612345678'),(6,'+442079460018'),(7,'+442079460019');
INSERT INTO chat VALUES (1,45,'+15551234567','',0),(2,43,'chat99','Carpool',0),(3,45,'+8615551234567',NULL,1),(4,45,'dana@example.com',NULL,0),(5,45,'+33612345678',NULL,0),(6,45,'+442079460018',NULL,0),
 -- The same group again.
 (7,43,'chat98','Carpool',0),(8,45,'+442079460019',NULL,0);
INSERT INTO chat_handle_join VALUES (1,1),(2,1),(2,2),(3,3),(4,4),(5,5),(6,6),(7,1),(7,2),(8,7);
INSERT INTO message (ROWID,text,attributedBody,handle_id,date,is_from_me,item_type,associated_message_type,is_spam,date_retracted,error) VALUES
 (1,'Hi Dana',NULL,0,789307200000000000,1,0,0,0,0,0),
 -- "Can we do Saturday at 2?", as macOS keeps the words of most messages.
 (2,NULL,X'040B73747265616D747970656481E803840140848484124E5341747472696275746564537472696E67008484084E534F626A656374008592848484084E53537472696E67019484012B1843616E20776520646F20536174757264617920617420323F86840269490118928484840C4E5344696374696F6E6172790094840169008686',1,789307260000000000,0,0,0,0,0,0),
 (3,'Loved "Hi Dana"',NULL,1,789307320000000000,0,0,2000,0,0,0),
 -- Her next one, from her address and long.
 (11,NULL,X'040B73747265616D747970656481E803840140848484194E534D757461626C6541747472696275746564537472696E67008484124E5341747472696275746564537472696E67008484084E534F626A6563740085928484840F4E534D757461626C65537472696E67018484084E53537472696E67019584012B81A1004C6F6E672073746F7279204C6F6E672073746F7279204C6F6E672073746F7279204C6F6E672073746F7279204C6F6E672073746F7279204C6F6E672073746F7279204C6F6E672073746F7279204C6F6E672073746F7279204C6F6E672073746F7279204C6F6E672073746F7279204C6F6E672073746F7279204C6F6E672073746F7279204C6F6E672073746F7279204C6F6E672073746F72792074686520656E6486840269490181A100928484840C4E5344696374696F6E6172790095840169008686',4,789307380000000000,0,0,0,0,0,0),
 (4,'I drive',NULL,2,789393600000000000,0,0,0,0,0,0),
 (5,'￼',NULL,0,789393660000000000,1,0,0,0,0,0),
 (6,NULL,NULL,1,789393720000000000,0,1,0,0,0,0),
 (7,'WIN NOW',NULL,3,789307200000000000,0,0,0,0,0,0),
 (8,'JUNK',NULL,3,789307260000000000,0,0,0,1,0,0),
 (9,'OLD',NULL,1,778464000000000000,0,0,0,0,0,0),
 (10,'TAKEN-BACK',NULL,1,789307200000000000,0,0,0,0,789307300000000000,0),
 -- Claire asked, and the user's answer wasn't sent; then something without words.
 (12,'Tu viens ?',NULL,5,789220800000000000,0,0,0,0,0,0),
 (13,'NOT-SENT',NULL,0,789220860000000000,1,0,0,0,0,22),
 (14,NULL,NULL,5,789220920000000000,0,0,0,0,0,0);
-- To be sent years from now.
INSERT INTO message (ROWID,text,handle_id,date,is_from_me) VALUES (15,'LATER',0,3000000000000000000,1);
INSERT INTO message (ROWID,text,handle_id,date) VALUES (16,'Tea?',6,789220200000000000),(19,'And cake?',7,789220260000000000),(17,'Who drives?',2,789393540000000000);
-- The user liked Dana's last message, and took a heart back; Dana's own doesn't count.
INSERT INTO message (ROWID,text,handle_id,date,is_from_me,associated_message_type) VALUES
 (20,'Loved',0,789307390000000000,1,2000),(21,'Removed',0,789307391000000000,1,3000),(22,'Liked',0,789307392000000000,1,2001),
 (23,'Loved',4,789307393000000000,0,2000),
 -- Claire's was taken back.
 (24,'Liked',0,789220930000000000,1,2001),(25,'Removed',0,789220931000000000,1,3001);
UPDATE message SET is_read = 1 WHERE is_from_me = 0 AND ROWID != 11;
-- A week of its own: Pat asks, and Robin and Lee are answered, Lee from another place.
INSERT INTO handle VALUES (21,'+15552220001'),(22,'+15552220002'),(23,'+15552220003'),(24,'lee@example.com');
INSERT INTO chat VALUES (21,45,'+15552220001',NULL,0),(22,45,'+15552220002',NULL,0),(23,45,'+15552220003',NULL,0),(24,45,'lee@example.com',NULL,0);
INSERT INTO chat_handle_join VALUES (21,21),(22,22),(23,23),(24,24);
INSERT INTO message (ROWID,text,handle_id,date,is_from_me,associated_message_type) VALUES
 (130,'Pick me up at 5?',21,790516800000000000,0,0),(131,'Hi',22,790516860000000000,0,0),(132,'Hello',0,790516920000000000,1,0),
 (133,'Free?',23,790516980000000000,0,0),(134,'Yes',0,790517040000000000,1,0),
 -- A reaction to Pat from before the last word, and one after the user's own last word.
 (135,'Liked',0,790516799000000000,1,2001),(136,'Liked',0,790517100000000000,1,2001);
INSERT INTO chat_message_join VALUES (21,130),(22,131),(22,132),(23,133),(24,134),(21,135),(24,136);
-- Taken back, as macOS 27 keeps it.
INSERT INTO message (ROWID,handle_id,date,date_edited) VALUES (18,1,789307500000000000,789307600000000000);
UPDATE message SET guid = 'M-' || ROWID;
-- One Max's heart stays when the other takes a thumbs up back.
INSERT INTO handle VALUES (31,'+15552220004'),(32,'+15552220005');
-- To which messages: the user's to Dana's long one, and Dana's to the user's first; to Sam's in the group
-- Dana's laugh in place of a heart, the user's emoji, and a heart of Claire's that she took back.
UPDATE message SET associated_message_guid = 'p:0/M-11' WHERE ROWID IN (20,21,22);
UPDATE message SET associated_message_guid = 'p:0/M-1' WHERE ROWID = 23;
INSERT INTO message (ROWID,text,handle_id,date,is_from_me,associated_message_type,associated_message_guid,associated_message_emoji) VALUES
 (201,'Loved',1,789393610000000000,0,2000,'p:0/M-4',NULL),(202,'Laughed',1,789393611000000000,0,2003,'p:0/M-4',NULL),
 (203,'Reacted',0,789393612000000000,1,2006,'bp:M-4','🎉'),
 (206,'Loved',31,789393612500000000,0,2000,'M-4',NULL),(207,'Liked',32,789393612600000000,0,2001,'M-4',NULL),(208,'Removed',32,789393612700000000,0,3001,'M-4',NULL),
 (204,'Loved',5,789393613000000000,0,2000,'M-4',NULL),(205,'Removed',5,789393614000000000,0,3000,'M-4',NULL);
INSERT INTO chat_message_join VALUES (2,206),(2,207),(2,208);
INSERT INTO chat_message_join VALUES (2,201),(2,202),(2,203),(2,204),(2,205);
INSERT INTO chat_message_join VALUES (1,20),(1,21),(1,22),(4,23),(5,24),(5,25),(1,18),(6,16),(8,19),(7,17),(1,15),(1,1),(1,2),(1,3),(1,9),(1,10),(2,4),(2,5),(2,6),(3,7),(3,8),(4,11),(5,12),(5,13),(5,14);
INSERT INTO message_attachment_join VALUES (5,1);
