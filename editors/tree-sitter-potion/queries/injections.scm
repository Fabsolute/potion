; The text of `sql"..."`, as SQL (when a SQL grammar is installed). The
; parts between the `${...}` are read as one text.
((sql_literal
  (sql_content) @injection.content)
  (#set! injection.language "sql")
  (#set! injection.combined))
