# Glossary

**Board (whiteboard).** A project canvas with a `surface` of `human` or `ai` (D-19). Docs say
"board"; the database tables are named `whiteboards`, `whiteboard_elements`, `whiteboard_seq`,
`whiteboard_files` and `whiteboard_element_log` (migration 007), because migration 001 already
owns the legacy Phase-0 `boards` tables (deferred custom board, not the product board).

**Human board.** A board with `surface = human`. Agents never write it, at any layer.

**AI board.** A board with `surface = ai`. Agents may create it and write their own elements
on it (D-20); `source_board_ids` optionally names human boards it derives from (D-22).
