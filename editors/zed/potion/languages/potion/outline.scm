(module_declaration
  (pure)? @context
  "module" @context
  name: (identifier) @name) @item

(function_declaration
  (visibility)? @context
  (pure)? @context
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

(extern_function
  (visibility)? @context
  (unchecked)? @context
  (pure)? @context
  "function" @context
  name: (identifier) @name
  parameters: (parameter_list) @context.extra
  (":" @context.extra
   return_type: (type) @context.extra)?) @item
