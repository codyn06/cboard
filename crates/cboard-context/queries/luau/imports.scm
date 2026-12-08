; require(<expression>): the argument text is resolved by the adapter (string path or Rojo instance path)
(function_call
  name: (identifier) @_fn
  arguments: (arguments . (_) @source .)
  (#eq? @_fn "require")) @import
