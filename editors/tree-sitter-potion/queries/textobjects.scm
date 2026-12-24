(function_declaration
  body: (block "{" (_)* @function.inside "}")) @function.around

(test_declaration
  body: (block "{" (_)* @function.inside "}")) @function.around

(module_declaration
  body: (module_body "{" (_)* @class.inside "}")) @class.around

(comment) @comment.inside
(comment)+ @comment.around
(doc_comment) @comment.inside
(doc_comment)+ @comment.around

(struct_declaration
  body: (struct_body "{" (_)* @class.inside "}")) @class.around

(server_declaration
  body: (server_body "{" (_)* @class.inside "}")) @class.around

(extern_server
  body: (server_body "{" (_)* @class.inside "}")) @class.around

(handler_declaration
  body: (block "{" (_)* @function.inside "}")) @function.around
