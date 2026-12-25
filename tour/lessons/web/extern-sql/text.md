# extern sql and unchecked sql

Extensions of Postgres bring functions and types that your schema files do not make. An `extern sql` block declares them once, for the queries of the whole project.

For the rare query that the compiler cannot follow there is `unchecked sql"..."`. Its values are still sent apart from the text; only the check against the schema is left out.
