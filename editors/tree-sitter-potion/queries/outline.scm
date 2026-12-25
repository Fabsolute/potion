(module_declaration
  (partial)? @context
  (pure)? @context
  "module" @context
  name: (identifier) @name) @item

(module_declaration
  "module" @context
  name: (string) @name) @item

(config_block
  (config) @name) @item

(config_entry
  application: (map_key) @name) @item

(struct_declaration
  (partial)? @context
  "struct" @context
  name: (identifier) @name) @item

(interface_declaration
  "interface" @context
  name: (identifier) @name) @item

(interface_handler
  kind: _ @context
  name: (identifier) @name) @item

(sigil_declaration
  (visibility)? @context
  (native) @context
  "sigil" @context
  name: (identifier) @name
  ":" @context.extra
  type: (type) @context.extra) @item

(pattern_declaration
  (visibility)? @context
  "pattern" @context
  name: (identifier) @name
  parameters: (parameter_list) @context.extra) @item

(struct_field
  name: (field_name) @name
  ":" @context.extra
  type: (type) @context.extra) @item

(function_declaration
  (visibility)? @context
  (pure)? @context
  (portable)? @context
  (inline)? @context
  "function" @context
  name: (_) @name
  ("as" @context.extra
   alias: (identifier) @context.extra)?
  parameters: (parameter_list) @context.extra
  (":" @context.extra
   return_type: (type) @context.extra)?) @item

(extern_module
  "extern" @context
  (elixir)? @context
  (rust)? @context
  "module" @context
  name: (_) @name
  ("as" @context.extra
   alias: (identifier) @context.extra)?) @item

(extern_sql
  "extern" @context
  (sql) @name) @item

(sql_type_declaration
  "type" @context
  name: (identifier) @name
  ("as" @context.extra
   as: (type) @context.extra)?) @item

(extern_struct
  (visibility)? @context
  "struct" @context
  name: (identifier) @name
  fields: (struct_fields) @context.extra) @item

(extern_function
  (visibility)? @context
  (unchecked)? @context
  (pure)? @context
  "function" @context
  name: (identifier) @name
  parameters: (parameter_list) @context.extra
  (":" @context.extra
   return_type: (type) @context.extra)?) @item

(extern_server
  "extern" @context
  "server" @context
  name: (identifier) @name) @item

(server_declaration
  (partial)? @context
  "server" @context
  name: (identifier) @name) @item

(handler_declaration
  (visibility)? @context
  kind: _ @context
  name: (identifier)? @name
  parameters: (parameter_list) @context.extra) @item

(supervisor_declaration
  "supervisor" @context
  name: (identifier) @name) @item

(supervisor_child
  value: (_) @context
  "as" @context
  name: (identifier) @name) @item

(supervisor_child
  value: (call_expression function: (_) @name)
  !name) @item

(migrate_block
  "migrate" @context
  from: (version) @name
  "to" @name
  to: (version) @name) @item

(migration
  ["upgrade" "downgrade"] @context
  name: (identifier) @name
  parameters: (parameter_list) @context.extra) @item

(test_declaration
  "test" @context
  name: (string) @name) @item

(const_declaration
  (visibility)? @context
  "const" @context
  name: (identifier) @name
  (":" @context.extra
   type: (type) @context.extra)?) @item
