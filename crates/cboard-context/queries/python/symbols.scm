; A decorated definition is captured whole so its decorators stay in the body; the adapter's
; `declaration` hook names it after what it wraps. Bare definitions are matched only under a
; module or block, so a decorated one is not captured twice.
(decorated_definition) @symbol
(module (function_definition) @symbol)
(module (class_definition) @symbol)
(block (function_definition) @symbol)
(block (class_definition) @symbol)
