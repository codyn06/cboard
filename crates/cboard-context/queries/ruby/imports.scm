; The whole call is the source: the adapter needs to tell require from require_relative.
(call !receiver method: (identifier) @fn (#any-of? @fn "require" "require_relative")) @import @source
