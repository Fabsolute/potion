; Potion syntax highlighting
; Zed: when patterns overlap, the later one wins, so generic rules come first.

(identifier) @variable

(comment) @comment
(doc_comment) @comment.doc

[
  "module"
  "function"
  "let"
  "extern"
] @keyword

(elixir) @keyword
(rust) @keyword
(sql) @keyword
(unchecked) @keyword
(defer) @keyword

[
  "return"
  "if"
  "else"
  "for"
  "while"
  "try"
  "raise"
  "const"
  "break"
  "continue"
] @keyword

(as_const "as" @keyword)
(label (identifier) @label)
(break_statement label: (identifier) @label)
(continue_statement label: (identifier) @label)

(for_source "in" @keyword)
(for_source ".." @operator)

(visibility) @keyword
(pure) @keyword
(inline) @keyword
(portable) @keyword

; Built-in types are plain identifiers in the grammar.
(type (identifier) @type)
(cast_expression type: (type) @type.builtin)
(cast_expression type: (type (identifier) @type))
((type (identifier) @type.builtin)
  (#any-of? @type.builtin "int" "int64" "float" "number" "bool" "void" "atom" "string" "pid" "bytes" "regex" "unknown" "node"))
(generic_type name: (identifier) @type)
((generic_type name: (identifier) @type.builtin)
  (#any-of? @type.builtin "list" "map" "pid" "Result" "Option" "server" "Topic" "ref" "stream" "task"))
((type (identifier) @type.builtin)
  (#any-of? @type.builtin "Result" "Option"))
(type_parameters (identifier) @type)
(default_type_parameter name: (identifier) @type)

(module_declaration name: (identifier) @type)
(extern_module name: (identifier) @type)
(extern_module name: (dotted_name (identifier) @type))
(extern_module name: (rust_path (identifier) @type))
(rust_path "::" @punctuation.delimiter)
(extern_module alias: (identifier) @type)
(extern_module "as" @keyword)
(extern_function name: (identifier) @function)
(extern_function name: (elixir_name) @function)
(extern_function alias: (identifier) @function)
(extern_function "as" @keyword)
; `extern sql { type inet as string; }`
(sql_type_declaration "type" @keyword)
(sql_type_declaration name: (identifier) @type)
(sql_type_declaration "as" @keyword)
(sql_type_modifiers (identifier) @type)
(function_declaration name: (identifier) @function)
(call_expression function: (identifier) @function)
(remote_function module: (identifier) @type)
(namespace_declaration "namespace" @keyword)
(use_declaration "use" @keyword)
(path (identifier) @type)
(rest_parameter) @operator
; `@Http.get(...)`: the `@` and the annotation function's name
(annotation "@" @attribute)
(annotation name: (path (identifier) @attribute .))
; `use Json.decode;`: a function (its name starts in lower case)
((use_declaration path: (path (identifier) @function .))
  (#match? @function "^[a-z_]"))
(use_declaration "as" @keyword)
((use_declaration alias: (identifier) @type)
  (#match? @type "^[A-Z]"))
((use_declaration alias: (identifier) @function)
  (#match? @function "^[a-z_]"))
(remote_function name: (identifier) @function)
(parameter name: (identifier) @variable.parameter)
(parameter_list (identifier) @variable.parameter)
(let_statement name: (identifier) @variable)

; Only the text: code inside `${...}` keeps its own colours.
(string "\"" @string)
(string_content) @string
; `sql"..."`: SQL, each token the same wherever a `${...}` stands
(sql_open) @string
(sql_literal "\"" @string)
((sql_word) @property
  (#not-match? @property "^(?i:select|from|where|and|or|not|in|is|null|like|ilike|similar|between|exists|as|on|join|left|right|inner|outer|full|cross|natural|using|group|by|order|having|limit|offset|fetch|union|all|intersect|except|distinct|insert|into|values|update|set|delete|returning|with|recursive|case|when|then|else|end|asc|desc|nulls|first|last|true|false|default|conflict|do|nothing|any|some|array|cast|over|partition|filter|within|window|lateral|only|for|of|share|skip|locked|nowait|create|alter|drop|table|add|column|primary|key|references|unique|check|constraint|index|view|if)$"))
((sql_word) @keyword
  (#match? @keyword "^(?i:select|from|where|and|or|not|in|is|null|like|ilike|similar|between|exists|as|on|join|left|right|inner|outer|full|cross|natural|using|group|by|order|having|limit|offset|fetch|union|all|intersect|except|distinct|insert|into|values|update|set|delete|returning|with|recursive|case|when|then|else|end|asc|desc|nulls|first|last|true|false|default|conflict|do|nothing|any|some|array|cast|over|partition|filter|within|window|lateral|only|for|of|share|skip|locked|nowait|create|alter|drop|table|add|column|primary|key|references|unique|check|constraint|index|view|if)$"))
((sql_call name: (sql_word) @function)
  (#not-match? @function "^(?i:select|from|where|and|or|not|in|is|null|like|ilike|similar|between|exists|as|on|join|left|right|inner|outer|full|cross|natural|using|group|by|order|having|limit|offset|fetch|union|all|intersect|except|distinct|insert|into|values|update|set|delete|returning|with|recursive|case|when|then|else|end|asc|desc|nulls|first|last|true|false|default|conflict|do|nothing|any|some|array|cast|over|partition|filter|within|window|lateral|only|for|of|share|skip|locked|nowait|create|alter|drop|table|add|column|primary|key|references|unique|check|constraint|index|view|if)$"))
(sql_cast "::" @operator)
(sql_cast type: (sql_word) @type)
(sql_quoted_name) @property
(sql_number) @number
(sql_string) @string
(sql_comment) @comment
(sql_operator) @operator
(escape_sequence) @string.escape
(regex) @string.regex
(atom) @string.special.symbol

(integer) @number
(float) @number
(boolean) @boolean

[
  "+" "-" "*" "/" "%"
  "==" "!=" "<" "<=" ">" ">="
  "&&" "||" "|>" "??" "!" "="
  "+=" "-=" "*=" "/=" "++" "--"
  "&" "|" "^" "~" "<<" ">>"
  "&=" "|=" "^=" "<<=" ">>=" "??="
] @operator

; `[n in xs -> n * 2]`
(list_comprehension "->" @operator)
(map_comprehension "->" @operator)

["(" ")" "{" "}" "[" "]"] @punctuation.bracket
(generic_type ["<" ">"] @punctuation.bracket)
; (after the brackets, so the closing `}` matches the `${`)
(interpolation "${" @punctuation.special "}" @punctuation.special)

; `"""..."""`, `sql"""..."""`, `html"""..."""`
(string "\"\"\"" @string)
(sql_literal "\"\"\"" @string)
; `html"..."`: HTML, coloured as in an HTML file (after the operators, so
; that `<`, `>` and `=` in a tag are HTML's)
(html_open) @string
(html_literal ["\"" "\"\"\""] @string)
(html_tag ["<" "</" ">" "/>"] @punctuation.bracket)
(html_tag_name) @tag
(html_attribute_name) @attribute
(html_attribute "=" @punctuation.delimiter)
(html_attribute_value) @string
(html_value_text) @string
(html_entity) @string.special
(html_comment) @comment
(html_doctype) @tag.doctype
["," ";" ":" "."] @punctuation.delimiter


; Maps
(map_key) @property
(field_name) @property
(map_entry shorthand: (identifier) @property)
(map_pattern_entry shorthand: (identifier) @property)
(spread "..." @operator)
(rest_pattern "..." @operator)

; Union types, match, ?
"match" @keyword
(type_declaration "type" @keyword)
(type_declaration name: (identifier) @type)
(union_type "|" @operator)
(match_arm "->" @operator)
(match_arm "if" @keyword)
(range_pattern ".." @operator)
(prefix_pattern "+" @operator)
(try_expression "?" @operator)
(let_statement "else" @keyword)

; Qualified types: `Shop.Price`
(qualified_type module: (identifier) @type)
(qualified_type name: (identifier) @type)
(type_declaration (visibility) @keyword)
(type_declaration (native) @keyword)
(sigil_declaration (native) @keyword)
(sigil_declaration "sigil" @keyword)
(sigil_declaration name: (identifier) @function.builtin)
(type_declaration name: (identifier) @type)
(as_pattern "as" @keyword)
(equal_pattern "==" @operator)

; Processes
(receive_expression "receive" @keyword)
(after_arm "after" @keyword)
(spawn_expression ["spawn" "spawn_link"] @keyword)
(function_declaration "receives" @keyword)
(spawn_block ["spawn" "spawn_link"] @keyword)
(spawn_block "receives" @keyword)
((call_expression function: (identifier) @function.builtin)
  (#any-of? @function.builtin "send" "self" "send_after" "monitor" "demonitor" "cancel_timer" "link" "unlink"))
(function_declaration (native) @keyword)

; Lambdas
(lambda "->" @operator)
(function_type "->" @operator)
(lambda_parameter name: (identifier) @variable.parameter)
(or_pattern "|" @operator)
(binding) @keyword

; Function values: `Int.to_string`, `System.Math.area` without a call. Modules
; start with a capital letter, variables don't, so `m.tea` stays a field.
((field_expression
  value: (identifier) @type
  field: (field_name) @function)
  (#match? @type "^[A-Z]"))
((field_expression
  value: (field_expression
    value: (identifier) @_root
    field: (field_name) @type)
  field: (field_name) @function)
  (#match? @_root "^[A-Z]"))
((field_expression
  value: (field_expression
    value: (field_expression
      value: (identifier) @_root
      field: (field_name) @type)
    field: (field_name) @type)
  field: (field_name) @function)
  (#match? @_root "^[A-Z]"))

; Structs: `struct User { name: string }`, `User("Ada", age: 36)`,
; `User(name, active: false) ->`, `ada.birthday()`.
"struct" @keyword
"interface" @keyword
(interface_declaration "for" @keyword)
(interface_declaration name: (identifier) @type)
(interface_declaration self: (identifier) @type)
(constrained_type_parameter name: (identifier) @type)
(interface_handler kind: _ @keyword)
(interface_handler name: (identifier) @function)
(struct_declaration name: (identifier) @type)
(struct_pattern name: (identifier) @type)
(struct_pattern name: (remote_function name: (identifier) @type))
(method_call_expression name: (identifier) @function)
; A capitalized call is a construction: `User(...)`, `Shop.Item(...)`.
((call_expression function: (identifier) @type)
  (#match? @type "^[A-Z]"))
((call_expression function: (remote_function name: (identifier) @type))
  (#match? @type "^[A-Z]"))

; Named patterns: `pattern Circle(r: float) -> (#circle, r);`, the type
; `Circle(float)` and the function value `List.map(xs, Circle)`.
(pattern_declaration "pattern" @keyword)
(pattern_declaration name: (identifier) @type)
(pattern_type name: (identifier) @type)
((argument_list (identifier) @type)
  (#match? @type "^[A-Z]"))

; Servers and supervisors: `server Cache(...) { export call get(...) ... }`,
; `supervisor App(strategy: :one_for_one) { Counter() as Clicks; }`.
"server" @keyword
"supervisor" @keyword
(server_declaration name: (identifier) @type)
(extern_struct name: (identifier) @type)
(extern_server name: (identifier) @type)
(supervisor_declaration name: (identifier) @type)
(handler_declaration kind: _ @keyword)
(handler_declaration name: (identifier) @function)
(handler_declaration "timeout" @keyword)
(interface_handler "timeout" @keyword)
(supervisor_child "as" @keyword)
(supervisor_child (manual) @keyword)
(supervisor_child "idle_timeout" @keyword)
(topic_value name: (identifier) @type.builtin)
(supervisor_child name: (identifier) @type)
(supervisor_child value: (identifier) @type)

; `bytes[u8(v), bytes(b, n), ...rest]`: segments read like calls.
(bytes_open) @type.builtin
(bytes_literal (call_expression function: (identifier) @function.builtin))
(bytes_segment kind: (identifier) @function.builtin)

; `partial struct User { ... }`
(partial) @keyword

; `migrate 0.1 to 0.2 { upgrade total(...) ... }`
(migrate_block ["migrate" "to"] @keyword)
(version) @number
(migration ["upgrade" "downgrade"] @keyword)
(migration name: (identifier) @property)

; `c ? a : b` (its `?` is in the condition's `try_expression`)
(conditional_expression ":" @operator)

; `test "adds" receives int { ... }`, `assert x == 1;` (test code)
(test_declaration "test" @keyword)
(test_declaration "receives" @keyword)
(assert) @keyword

(config) @keyword

; Constants: `export const READ = 0b100;`, and a name in capitals wherever
; it stands (`READ ->`, `Files.READ`, `1..MAX`). Last, so they win.
((identifier) @constant
  (#match? @constant "^[A-Z][A-Z0-9_]*[A-Z0-9]$"))
(const_declaration name: (identifier) @constant)
(constant_pattern name: (identifier) @constant)
((field_name) @constant
  (#match? @constant "^[A-Z][A-Z0-9_]*[A-Z0-9]$"))
; (but a module or a type in capitals stays one: `IO.puts`, `: URI`)
(remote_function module: (identifier) @type)
(constant_pattern module: (identifier) @type)
(type (identifier) @type)
(path (identifier) @type)
(module_declaration name: (identifier) @type)
(extern_module name: (identifier) @type)
(struct_declaration name: (identifier) @type)
