# Amazon Redshift

A Table can come from a table or a view of Amazon Redshift, or from a query over them.

**It has not been tried with a real cluster.** The code follows Amazon's documentation. Check the
values of the first Table you add against the source.

**It is read only.** Nothing is ever written to the cluster.

## Turn it on

The person who runs the server starts it with `--features warehouses`. Then **Get data** shows the
form for Redshift. The flag only shows the form; rights are checked with or without it.

## Connect

1. Make a user that can only read:

   ```sql
   CREATE USER alephgrid_read PASSWORD 'md5…';
   GRANT USAGE ON SCHEMA sales TO alephgrid_read;
   GRANT SELECT ON ALL TABLES IN SCHEMA sales TO alephgrid_read;
   ```

   The sign-in uses Postgres's methods. A user whose password is stored with SHA-256 cannot sign
   in; give it an MD5 password, as above. IAM sign-in is not supported.
2. Give the host of the cluster or workgroup, the port (5439 unless yours differs), the database,
   the user and the password.

Encryption, addresses and the limit of ten tries a minute are as for
[Postgres](OPERATIONS.md#linked-postgres-tables).

## What a read does

- Each read is one read-only transaction. The whole table is read each time.
- Redshift does not enforce primary keys. After each read Alephgrid checks that the key tells the
  rows apart. When a declared key does not, the Table is linked without one. When it stops being
  true later, the refresh says so and changes nothing.
- A query runs in Alephgrid over copies of the tables it names, not in Redshift.
- Cancel asks the cluster to stop the statement, then closes the connection.

Limits: 10,000,000 rows for one Table and 30 minutes for one read.

## Types

Whole numbers, `REAL`, `DOUBLE PRECISION`, `BOOLEAN`, `DATE`, `TIMESTAMP` and `DECIMAL` keep their
kind. `TIMESTAMPTZ` is read in UTC. `SUPER` becomes JSON text. `TIMETZ`, `VARBYTE`, `GEOMETRY`,
`HLLSKETCH` and intervals become text.
