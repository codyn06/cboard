; Declarations that become symbol nodes (kind = node type).
[
  (function_declaration)
  (generator_function_declaration)
  (class_declaration)
  (abstract_class_declaration)
  (interface_declaration)
  (type_alias_declaration)
  (enum_declaration)
  (method_definition)
  (method_signature)
] @symbol

; `const f = () => ...` and friends: a function-valued variable is a function symbol.
(variable_declarator
  value: [
    (arrow_function)
    (function_expression)
    (generator_function)
  ]) @function
