-- M3A: relay rooms now carry the project's scene document. Rooms shared before this version hold
-- the old per-table sync document ('legacy'): they are kept, never joined, and must be re-shared.
ALTER TABLE project_sync_rooms
  ADD COLUMN doc_kind TEXT NOT NULL DEFAULT 'legacy' CHECK (doc_kind IN ('legacy', 'scene'));
