(function_declaration) @symbol
(method_declaration) @symbol
(type_spec) @symbol
(type_alias) @symbol
; Package-level constants and variables, single or in a block.
(source_file (const_declaration (const_spec) @symbol))
(source_file (var_declaration (var_spec) @symbol))
(source_file (var_declaration (var_spec_list (var_spec) @symbol)))
