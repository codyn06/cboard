; `source x` and `. x` with the first argument a plain word or quoted string.
(command
  name: (command_name (word) @fn)
  .
  argument: (word) @source
  (#any-of? @fn "source" ".")) @import
(command
  name: (command_name (word) @fn)
  .
  argument: (string) @source.string
  (#any-of? @fn "source" ".")) @import
