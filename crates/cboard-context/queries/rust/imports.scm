; The whole statement is the source (the adapter parses `use` trees). Only file-level statements:
; an inline `mod x { ... }` has its own module path, which the resolver does not follow.
(source_file (use_declaration) @import @source)
; `mod foo;` is a symbol too, and the walk reads imports only below non-symbol nodes, so its name is captured.
(source_file (mod_item name: (identifier) @import @source !body))
