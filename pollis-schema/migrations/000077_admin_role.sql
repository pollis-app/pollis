-- #294: Admin is a built-in group role. Its members are the group's admins, stored as they always
-- were (group_member.role = 'admin'); nothing here changes that. This adds its one setting, who
-- may mention @admin (default 0: only admins), and keeps every group's own role (the group_tag
-- rows of 000075, which hold group roles) off the built-in role's name.

ALTER TABLE groups ADD COLUMN admin_role_mentionable INTEGER NOT NULL DEFAULT 0
    CHECK (admin_role_mentionable IN (0, 1));

-- Roles made before the name was reserved (dev only: nothing has shipped) step aside, as a
-- Discord role called Admin does on import. One whose new name is taken keeps its old one;
-- the triggers below stop any new row or rename from taking it.
UPDATE OR IGNORE group_tag SET name = name || '-discord'
    WHERE name IN ('admin', 'admins') AND discord_role_id IS NOT NULL;
UPDATE OR IGNORE group_tag SET name = name || '-2'
    WHERE name IN ('admin', 'admins');

CREATE TRIGGER IF NOT EXISTS group_tag_name_not_admin_insert
BEFORE INSERT ON group_tag
FOR EACH ROW
WHEN NEW.name IN ('admin', 'admins')
BEGIN
    SELECT RAISE(ABORT, 'admin is the built-in Admin role');
END;

CREATE TRIGGER IF NOT EXISTS group_tag_name_not_admin_update
BEFORE UPDATE OF name ON group_tag
FOR EACH ROW
WHEN NEW.name IN ('admin', 'admins')
BEGIN
    SELECT RAISE(ABORT, 'admin is the built-in Admin role');
END;

-- Account deletion collapses a person's audit fields on the role tables (`roles::purge_user`):
-- by index, not a read of every role and membership row (tests/group_roles_query_plan.rs).
CREATE INDEX IF NOT EXISTS idx_group_tag_created_by ON group_tag (created_by);
CREATE INDEX IF NOT EXISTS idx_group_tag_member_added_by ON group_tag_member (added_by);
