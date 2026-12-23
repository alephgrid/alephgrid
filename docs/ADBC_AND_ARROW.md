# ADBC sources and Arrow files

## Arrow files

Arrow is a file format that keeps a table column by column, with the type of each column.

**In.** Get data reads `.arrow`, `.arrows`, `.feather` and `.ipc` files. Both forms of the format
work: the file form and the stream form, plain or compressed with LZ4 or Zstandard. The preview
shows the first rows and the column types, as for a CSV file. Feather version 1 files are an
older format. They are refused with a message that says so.

**Out.** A Table, a filtered view or the result of a query can be exported as `.arrow`, beside
CSV, Parquet and JSON lines. The export holds the rows and columns shown, in their order. Over
HTTP this is `format=arrow` ([PROTOCOL.md](PROTOCOL.md)).

Nothing is downloaded for this. The reader and the writer are part of the program.

An uploaded file is not trusted. The server decodes it in a separate process with no environment
variables and a time limit of ten minutes. On Linux that process may use at most 8 GiB of address
space. A damaged file can end that process, not the server. The result is a Parquet copy in the
upload's own directory, and the workbook imports that copy.

Some types change on the way in:

| In the Arrow file | In the workbook |
|---|---|
| Dictionary and run-end encoded columns | The type of their values |
| Half-precision numbers | `FLOAT` |
| 256-bit decimals | `DECIMAL` up to 38 digits, text beyond that |
| Durations and intervals | Text |
| Columns with no type (all null) | Text |

## ADBC sources

ADBC is a standard way to read a database as Arrow data. Each kind of database has a driver: a
native library, made by someone else, that runs inside the program that loads it. A table read
this way opens as a connected Table. It is read-only and is read again when you refresh it. To
change values, make an editable copy.

### Allow a driver

No driver is allowed by default. Get data lists ADBC under *Needs setup*, with the flag that turns
it on, and offers no form for it. The person running the server
names each driver at start:

```sh
alephgrid --adbc-driver warehouse=postgresql:/opt/adbc/libadbc_driver_postgresql.so
```

The form is `NAME=PROTOCOL:PATH`.

- **NAME** is what people pick in Get data: letters, digits, `-` and `_`.
- **PROTOCOL** is how the driver is addressed: `postgresql` or `flight_sql`. Other drivers are not
  supported yet, because the server would not know how to check where they connect.
- **PATH** is the absolute path of the library. The server does not start if it is not there.

Repeat the flag for more drivers, or list them in `ALEPHGRID_ADBC_DRIVERS` with commas between.
To take a driver away, start the server without it. Its connections then stop working. Tables
already read keep their rows.

A driver is code that runs as the server's user. Name only libraries you trust, and keep their
files writable only by an administrator.

### Add a connection

Choose *Get data*, then *ADBC*. Pick a driver and fill in the host, the database, the user and the
password. For Flight SQL, *Database or catalog* is the catalog, and the user may be empty. With
accounts on, only an administrator of the server who also owns the space can add one. Editors of
the space can then read tables through it. Use a sign-in that can only read.

### What is checked

- **The library.** A request can only name a driver on the list. No request can send a path, a
  file name or a driver option. `GET /api/config` gives the names and protocols, never the paths.
- **The address.** The host, port, database and user are separate fields, and the server puts the
  address together. The host follows the rule of Postgres connections: private and loopback
  addresses are refused, except on a server without accounts that listens only on this computer,
  or with `--allow-private-lake-endpoints`. Link-local addresses are refused in both cases, unless
  that flag is set. The check runs again before each read.
- **Encryption.** It is on, with the certificate checked, unless the connection turns it off.
  Turning it off follows the same rule as for Postgres.
- **The password** is sealed like every source password. It goes to the reading process on its
  standard input. It is never sent to a browser and is removed from error messages.
- **The process.** A driver never loads in the server itself. A separate process loads it, with no
  environment variables and a limit of ten minutes, reads one thing and ends.
- **The statements.** The server sends one kind of statement: `SELECT *` from a table the driver
  itself listed. A query a person writes is never sent to the database. The server copies the
  tables it names and runs the query over the copies.
- **Writing.** Nothing is ever written back through ADBC.

### Limits to know

- With `postgresql`, the driver connects to the address that was checked. With `flight_sql`, the
  driver looks the host name up again itself, and the database may tell it to fetch rows from
  other hosts. The address check does not cover those. Allow a Flight SQL driver only for databases you trust, and limit with a firewall
  where the server may connect.
- The separate process has the server's own rights to files. It is not a sandbox.
- A preview or a list of columns starts reading the table and stops after the first rows. Some
  drivers fetch more than that before they stop.
- A query over several tables reads them one after another, not in one snapshot.
- Postgres `numeric` columns become `DOUBLE`, as in the built-in Postgres source.
- A connection cannot name its own certificate authority. The system's list is used.
- A refresh reads the whole table, up to the row limit of linked tables.
