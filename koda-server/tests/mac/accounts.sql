-- Made-up accounts as macOS keeps them (`Library/Accounts/Accounts4.sqlite`).
CREATE TABLE ZACCOUNT (Z_PK INTEGER PRIMARY KEY, ZPARENTACCOUNT INTEGER, ZACCOUNTDESCRIPTION VARCHAR, ZIDENTIFIER VARCHAR, ZUSERNAME VARCHAR);
INSERT INTO ZACCOUNT VALUES (1,NULL,'iCloud','PARENT','me@example.com'),(2,1,NULL,'MINE',''),(3,NULL,'Others','OTHERS','other@example.com'),(4,NULL,'Web','UNUSED','x'),(5,NULL,'Google','GMAIL','someone@gmail.example');
