; The argument expression is the source; the adapter accepts a string literal or __DIR__ . 'x'.
; `use` namespace statements are not matched: they name classes, not files.
(require_expression (_) @source) @import
(require_once_expression (_) @source) @import
(include_expression (_) @source) @import
(include_once_expression (_) @source) @import
