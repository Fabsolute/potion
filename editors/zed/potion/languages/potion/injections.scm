; The text of `sql"..."`, as SQL (the extension brings the SQL grammar).
; Each part between the `${...}` is read on its own: read as one, the
; parts of every query in a file would run together.
((sql_literal
  (sql_content) @injection.content)
  (#set! injection.language "sql"))
