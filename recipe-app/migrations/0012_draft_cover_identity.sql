DROP INDEX draft_cover_candidates_owner_draft_revision;
ALTER TABLE draft_cover_candidates DROP COLUMN draft_revision;
CREATE INDEX draft_cover_candidates_owner_draft
    ON draft_cover_candidates(owner_token_id, draft_id);
