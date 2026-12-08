; Declarations that become symbol nodes (kind = node type). The JavaScript grammar has no
; interfaces, type aliases, enums, abstract classes or method signatures.
[
  (function_declaration)
  (generator_function_declaration)
  (class_declaration)
  (method_definition)
] @symbol

; `const f = () => ...` and friends: a function-valued variable is a function symbol.
(variable_declarator
  value: [
    (arrow_function)
    (function_expression)
    (generator_function)
  ]) @function
