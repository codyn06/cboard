; `function f`, `local function f`, `function M.f`, `function M:m`
(function_declaration) @function

; `local f = function() end` and `M.f = function() end`
(assignment_statement
  (expression_list value: (function_definition))) @function

; `type T = ...` and `export type T = ...`
(type_definition) @type
