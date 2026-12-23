# MySQL and MariaDB

A Table can come from a table or a view of MySQL or MariaDB, or from a query over them. It stays
connected: refresh it when you ask, or on a schedule.

**It is read only.** Nothing is ever written to the database. To change values, make an editable
copy of the Table.

Tried with MySQL 26.10. The MariaDB parts are written but have not been run against MariaDB.

## Connect

1. Make a database user that can only read:

   ```sql
   CREATE USER 'alephgrid_read'@'%' IDENTIFIED BY '…';
   GRANT SELECT, SHOW VIEW ON shop.* TO 'alephgrid_read'@'%';
   ```

2. In a workbook, choose **Get data**, then **MySQL**. Give the host, the port (3306 unless yours
   differs), the database, the user and the password. A space owner does this once. After that,
   editors of the space choose the connection.
3. Choose a table or write a query, look at the first rows, and add it.

One connection reads one database. Tables of other databases are "not found", even when the user
could read them.

**Encryption** is on, and the server's certificate is checked. If the database uses its own
certificate authority, paste that certificate. Encryption can be off only on the terms below.

**Addresses.** The rules are those for Postgres ([OPERATIONS.md](OPERATIONS.md#linked-postgres-tables)):
private and loopback addresses are refused, and so is a connection without TLS, unless the server
runs on your own computer without accounts, or its operator allows them with
`--allow-private-lake-endpoints`. Cloud metadata addresses need that flag too. A person may try ten
connections a minute.

**Without encryption the password is not safe.** With encryption off, a MySQL 8 server may ask for
the password under a key that it sends itself. Nobody checks that key. Someone between the two
computers can send their own key and read the password. Use this only on a network you trust.

## What a read does

- Each read is one read-only transaction over one snapshot (`REPEATABLE READ`). Tables that use an
  engine without transactions, such as MyISAM, can change while they are read.
- The whole table is read each time. Rows are then merged by the primary key, so a refresh shows
  what was added, changed and deleted. Without a key, the Table's rows are replaced.
- A key must tell rows apart after the copy. MySQL compares text by its collation, so check a text
  key that you choose yourself.
- A query runs in Alephgrid over copies of the tables it names, not in MySQL. Write it in the SQL
  of Alephgrid's SQL editor. All its tables come from one snapshot.
- Cancel stops the statement in the database too: the server signs in a second time and ends its
  own connection. If that fails, the time limit ends it.

Limits: 10,000,000 rows for one Table, 30 minutes for one read, two minutes to list tables or show
the first rows, and 64 MB for one row.

## Types

| MySQL or MariaDB | In the Table |
|---|---|
| `TINYINT`, also `TINYINT(1)` and `BOOL` | Whole number. `BOOL` can hold 2 or -1, so it is not made true or false |
| `SMALLINT`, `MEDIUMINT`, `INT`, `BIGINT`, `YEAR` | Whole number |
| Unsigned whole numbers | Whole number of a size that holds every value |
| `DECIMAL` up to 38 digits | Exact decimal |
| `DECIMAL` over 38 digits | Text, so that no digit is lost |
| `FLOAT`, `DOUBLE` | Number |
| `BIT(1)` | True or false |
| `BIT(2)` to `BIT(64)` | Whole number |
| `DATE`, `DATETIME` | Date, or date and time without a time zone. `0000-00-00` becomes empty |
| `TIMESTAMP` | Date and time with a time zone, read in UTC |
| `TIME` | Time. If a value is negative or over 24 hours, the column is text |
| `CHAR`, `VARCHAR`, `TEXT`, `ENUM`, `SET`, `JSON` | Text |
| `BINARY`, `VARBINARY`, `BLOB`, `VECTOR` | Text in hexadecimal |
| Geometry types | Text (WKT) |
| `UUID` (MariaDB) | UUID |

If the columns change at the source, a refresh says so and changes nothing. Add the table again.

## Tests

`ALEPHGRID_TEST_MYSQL_URL=mysql://user:password@127.0.0.1:3306/db cargo test -p alephgrid-server --test sources`
runs the end-to-end test against a real server. The user must be able to create tables. Use a
database made for tests.
