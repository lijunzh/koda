-- Made-up contacts as macOS keeps them (`AddressBook-v22.abcddb`).
CREATE TABLE ZABCDRECORD (Z_PK INTEGER PRIMARY KEY, ZFIRSTNAME VARCHAR, ZLASTNAME VARCHAR, ZNICKNAME VARCHAR, ZORGANIZATION VARCHAR);
CREATE TABLE ZABCDPHONENUMBER (Z_PK INTEGER PRIMARY KEY, ZOWNER INTEGER, ZFULLNUMBER VARCHAR);
CREATE TABLE ZABCDEMAILADDRESS (Z_PK INTEGER PRIMARY KEY, ZOWNER INTEGER, ZADDRESS VARCHAR);
INSERT INTO ZABCDRECORD VALUES (1,'Dana','Doe',NULL,NULL),(2,NULL,NULL,'Sam',NULL),(3,'Claire',NULL,NULL,NULL),
 -- Dana's address on a card of its own, and two who share a number.
 (4,'Dana','Doe',NULL,NULL),(5,'Alex','Roe',NULL,NULL),(6,'Kim','Roe',NULL,NULL),
 -- One whose name is a part of the other's.
 (7,'Al',NULL,NULL,NULL),
 -- Dana once more, without her last name.
 (8,'Dana',NULL,NULL,NULL),
 -- Pat's number is on a card for two, too, and Lee's address is on a card with more of a name.
 (9,'Pat',NULL,NULL,NULL),(10,'Pat & Robin',NULL,NULL,NULL),(11,'Lee',NULL,NULL,NULL),(12,'Lee','E Poe',NULL,NULL),
 -- Two of one name.
 (13,'Max',NULL,NULL,NULL),(14,'Max',NULL,NULL,NULL);
INSERT INTO ZABCDPHONENUMBER VALUES (1,1,'1 (555) 123-4567 ext. 9'),(2,3,'06 12 34 56 78'),(3,3,''),(4,5,'+44 (0)20 7946 0018'),(5,6,'+44 20 7946 0018'),(6,7,'+44 20 7946 0018'),
 -- Their other number, with the cards in another order.
 (7,7,'+44 20 7946 0019'),(8,6,'020 7946 0019'),(9,5,'+44 20 7946 0019'),(10,8,'555.123.4567'),
 (11,9,'+15552220001'),(12,10,'+15552220001'),(13,10,'+15552220002'),(14,11,'15552220003'),(15,12,'(555) 222-0003'),
 (16,13,'+15552220004'),(17,14,'+15552220005');
INSERT INTO ZABCDEMAILADDRESS VALUES (1,2,'Sam@Example.com'),(2,4,'dana@example.com'),(3,11,'lee@example.com');
