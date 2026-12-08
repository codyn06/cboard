; Declarations are matched anywhere; the adapter's `declaration` hook drops the ones that are not file-level
; (locals, `struct` uses inside a typedef, variables) by returning an empty name.
(function_definition) @symbol
; Prototypes (in headers); the hook keeps only declarators that contain a function declarator.
(declaration declarator: (function_declarator)) @symbol
(declaration declarator: (pointer_declarator)) @symbol
(struct_specifier body: (_)) @symbol
(union_specifier body: (_)) @symbol
(enum_specifier body: (_)) @symbol
(type_definition) @symbol
