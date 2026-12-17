import { errorMessage } from "../utils/errorMessage";
import React, { useState } from "react";
import { useTranslation } from "react-i18next";
import { appStore } from "../stores/appStore";
import { observer } from "mobx-react-lite";
import { invoke } from "../bridge";
import { useQueryClient } from "@tanstack/react-query";
import { useNameSlug } from "../hooks/useNameSlug";
import { groupQueryKeys } from "../hooks/queries/useGroups";
import { TextInput } from "../components/ui/TextInput";
import { TextArea } from "../components/ui/TextArea";
import { Button } from "../components/ui/Button";
import { PageColumn } from "../components/ui/PageColumn";
import { FormActions } from "../components/ui/FormActions";
import { Switch } from "../components/ui/Switch";
import { LinkButton } from "../components/ui/LinkButton";
import type { Group } from "../types";
import { EmptyState } from "../components/ui/EmptyState";
import { useBeginNewGroupMove } from "../hooks/queries/useDiscordMove";

/** Where to go once the group exists: the group, or its Bring in history (#1180). */
type CreateGroupNext = "group" | "history";

interface CreateGroupProps {
  onSuccess?: (groupId: string, next: CreateGroupNext) => void;
}

export const CreateGroup: React.FC<CreateGroupProps> = observer(({ onSuccess }) => {
  const { t } = useTranslation("channels");
  const { currentUser, addGroup, setSelectedGroupId } = appStore;
  const queryClient = useQueryClient();
  const { name, slug, onNameChange, onSlugChange, finalSlug: resolveFinalSlug } = useNameSlug();
  const [description, setDescription] = useState("");
  const [createTextChannel, setCreateTextChannel] = useState(false);
  const [createVoiceChannel, setCreateVoiceChannel] = useState(false);
  const [isLoading, setIsLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const moveFromDiscord = useBeginNewGroupMove();

  // Moving a group (#1180, #2545): no name is asked for. The core creates the group, which takes
  // the Discord server's name once it is linked, and Discord's page opens in the browser.
  const startMove = () => {
    if (isLoading || moveFromDiscord.isPending) {
      return;
    }
    setError(null);
    moveFromDiscord.mutate(t("import:move.newGroupProvisionalName"), {
      onSuccess: ({ group_id }) => {
        setSelectedGroupId(group_id);
        onSuccess?.(group_id, "history");
      },
      onError: (err) => setError(errorMessage(err, t("import:move.discord.beginFailed"))),
    });
  };

  const create = async () => {
    if (isLoading) {
      return;
    }
    if (!name.trim()) {
      setError(t("errors.nameRequired"));
      return;
    }
    const finalSlug = resolveFinalSlug();
    if (!finalSlug) {
      setError(t("createGroup.slugInvalid"));
      return;
    }
    if (!currentUser) {
      setError(t("errors.userNotFound"));
      return;
    }
    setIsLoading(true);
    setError(null);
    try {
      const group = await invoke<{ id: string; name: string; description?: string; owner_id: string; created_at: string }>(
        'create_group',
        {
          name: name.trim(),
          description: description.trim() || null,
          ownerId: currentUser.id,
          createDefaultTextChannel: createTextChannel,
          createDefaultVoiceChannel: createVoiceChannel,
        },
      );
      const groupData: Group = {
        id: group.id,
        slug: finalSlug,
        name: group.name,
        description: group.description || '',
        created_by: group.owner_id,
        created_at: new Date(group.created_at).getTime(),
        updated_at: new Date(group.created_at).getTime(),
      };
      addGroup(groupData);
      setSelectedGroupId(groupData.id);
      queryClient.invalidateQueries({ queryKey: groupQueryKeys.userGroupsWithChannels(currentUser.id) });
      onSuccess?.(group.id, "group");
    } catch (err) {
      setError(errorMessage(err, t("createGroup.createFailed")));
    } finally {
      setIsLoading(false);
    }
  };

  const handleSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    void create();
  };

  if (!currentUser) {
    return (
      <EmptyState testId="create-group-no-user">{t("errors.signInRequired")}</EmptyState>
    );
  }

  return (
    <PageColumn
      as="form"
      paneTestId="create-group-page"
      data-testid="create-group-form"
      onSubmit={handleSubmit}
    >
      <TextInput
        label={t("createGroup.nameLabel")}
        value={name}
        onChange={onNameChange}
        placeholder={t("createGroup.namePlaceholder")}
        disabled={isLoading}
        id="create-group-name"
        required
      />
      {/* Preserve testid for E2E */}
      <input data-testid="create-group-name-input" type="hidden" value={name} readOnly />

      <TextInput
        label={t("createGroup.slugLabel")}
        value={slug}
        onChange={onSlugChange}
        placeholder={t("createGroup.slugPlaceholder")}
        disabled={isLoading}
        id="create-group-slug"
        required
        description={t("createGroup.slugDescription")}
      />
      <input data-testid="create-group-slug-input" type="hidden" value={slug} readOnly />

      <TextArea
        label={t("createGroup.descriptionLabel")}
        value={description}
        onChange={setDescription}
        placeholder={t("createGroup.descriptionPlaceholder")}
        disabled={isLoading}
        rows={3}
        id="create-group-description"
      />
      <input data-testid="create-group-description-input" type="hidden" value={description} readOnly />

      <Switch
        label={t("createGroup.textChannelLabel")}
        checked={createTextChannel}
        onChange={setCreateTextChannel}
        disabled={isLoading}
        description={t("createGroup.textChannelDescription")}
      />

      <Switch
        label={t("createGroup.voiceChannelLabel")}
        checked={createVoiceChannel}
        onChange={setCreateVoiceChannel}
        disabled={isLoading}
        description={t("createGroup.voiceChannelDescription")}
      />

      {error && (
        <p data-testid="create-group-error" className="text-secondary font-mono text-danger">
          {error}
        </p>
      )}

      <FormActions>
        <Button
          data-testid="create-group-submit-button"
          type="submit"
          isLoading={isLoading}
          loadingText={t("createGroup.submitting")}
        >
          {t("createGroup.submit")}
        </Button>
      </FormActions>

      {/* Moving a group (#2545): starts a Discord move into a new group named after the server. */}
      <p className="text-secondary text-muted" data-testid="create-group-moving">
        {t("import:move.newGroup.question")}{" "}
        <LinkButton data-testid="create-group-see-how" disabled={isLoading || moveFromDiscord.isPending} onClick={startMove}>
          {moveFromDiscord.isPending ? t("import:move.discord.beginning") : t("import:move.newGroup.seeHow")}
        </LinkButton>
      </p>
    </PageColumn>
  );
});
