import { errorMessage } from "../utils/errorMessage";
import React, { useState } from "react";
import { useTranslation } from "react-i18next";
import { appStore } from "../stores/appStore";
import { observer } from "mobx-react-lite";
import { invoke } from "../bridge";
import { useQueryClient } from "@tanstack/react-query";
import { useNameSlug } from "../hooks/useNameSlug";
import { groupQueryKeys, useUserGroupsWithChannels } from "../hooks/queries/useGroups";
import { TextInput } from "../components/ui/TextInput";
import { TextArea } from "../components/ui/TextArea";
import { Button } from "../components/ui/Button";
import type { Channel } from "../types";
import { EmptyState } from "../components/ui/EmptyState";
import { PageColumn } from "../components/ui/PageColumn";
import { FormActions } from "../components/ui/FormActions";
import { RadioList } from "../components/ui/RadioList";
import { SecretMemberPicker } from "../components/Channels/SecretMemberPicker";

interface CreateChannelProps {
  /** `channelId` is empty when there was nothing to create (no group chosen). */
  onSuccess?: (channelId: string) => void;
}

export const CreateChannel: React.FC<CreateChannelProps> = observer(({ onSuccess }) => {
  const { t } = useTranslation("channels");
  const { selectedGroupId, currentUser, addChannel, groups, setSelectedChannelId, newChannelCategoryId } = appStore;
  const queryClient = useQueryClient();
  const { name, slug, onNameChange, onSlugChange, finalSlug: resolveFinalSlug } = useNameSlug();
  const [description, setDescription] = useState("");
  const [isLoading, setIsLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // #2555: public or secret, fixed at creation. Anyone may make a secret channel; a channel the
  // whole group sees stays an admin's, as the group menu's "New channel" was.
  const [pickedVisibility, setVisibility] = useState<"public" | "secret" | null>(null);
  const [memberIds, setMemberIds] = useState<Set<string>>(() => new Set());
  // #2581: the roles it is given to (admins only), whose people are in it now and later.
  const [roleIds, setRoleIds] = useState<Set<string>>(() => new Set());

  const currentGroup = groups.find((g) => g.id === selectedGroupId);
  // Created from a category's "+" (#2031): it lands at the bottom of that category.
  const { data: tree } = useUserGroupsWithChannels();
  const category = newChannelCategoryId
    ? tree?.find((g) => g.id === selectedGroupId)?.categories.find((k) => k.id === newChannelCategoryId)
    : undefined;
  const isAdmin = tree?.find((g) => g.id === selectedGroupId)?.current_user_role === "admin";
  const visibility = pickedVisibility ?? (isAdmin ? "public" : "secret");
  const secret = visibility === "secret";
  const exclude = React.useMemo(() => new Set(currentUser ? [currentUser.id] : []), [currentUser]);

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!name.trim()) {
      setError(t("errors.nameRequired"));
      return;
    }
    const finalSlug = resolveFinalSlug();
    if (!finalSlug) {
      setError(t("createChannel.slugRequired"));
      return;
    }
    // A name whose slug another channel has is refused by pollis-core (#2525),
    // the same check and message on every client.
    if (!currentUser) {
      setError(t("errors.userNotFound"));
      return;
    }
    if (!selectedGroupId) {
      setError(t("createChannel.noGroupSelected"));
      return;
    }
    setIsLoading(true);
    setError(null);
    try {
      const channel = await invoke<{ id: string; group_id: string; name: string; description?: string; slug?: string | null }>(
        'create_channel',
        {
          groupId: selectedGroupId,
          name: name.trim(),
          description: description.trim() || null,
          creatorId: currentUser.id,
          categoryId: category?.id ?? null,
          visibility,
          memberIds: secret ? [...memberIds] : [],
          roleIds: secret ? [...roleIds] : [],
        },
      );
      const channelData: Channel = {
        id: channel.id,
        group_id: channel.group_id,
        slug: channel.slug ?? finalSlug,
        name: channel.name,
        description: channel.description || '',
        category_id: category?.id ?? null,
        visibility,
        created_by: currentUser.id,
        created_at: Date.now(),
        updated_at: Date.now(),
      };
      addChannel(channelData);
      setSelectedChannelId(channelData.id);
      // Invalidate both channel queries so the sidebar and group page reflect the new channel
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: groupQueryKeys.userGroupsWithChannels(currentUser.id) }),
        queryClient.invalidateQueries({ queryKey: groupQueryKeys.channels(selectedGroupId) }),
      ]);
      onSuccess?.(channel.id);
    } catch (err) {
      setError(errorMessage(err, t("createChannel.createFailed")));
    } finally {
      setIsLoading(false);
    }
  };

  if (!currentUser) {
    return (
      <EmptyState testId="create-channel-no-user">{t("errors.signInRequired")}</EmptyState>
    );
  }

  if (!selectedGroupId || !currentGroup) {
    return (
      <EmptyState
        testId="create-channel-no-group"
        actions={
          <Button
            variant="ghost"
            data-testid="create-channel-go-home-button"
            onClick={() => onSuccess?.("")}
          >
            {t("createChannel.goHome")}
          </Button>
        }
      >
        {t("createChannel.selectGroupFirst")}
      </EmptyState>
    );
  }

  return (
    <PageColumn
      as="form"
      paneTestId="create-channel-page"
      data-testid="create-channel-form"
      onSubmit={handleSubmit}
    >
      {category && (
        <p data-testid="create-channel-category" className="text-secondary text-dim">
          {t("categories.createIn", { name: category.name })}
        </p>
      )}
      <TextInput
        label={t("createChannel.nameLabel")}
        value={name}
        onChange={onNameChange}
        placeholder={t("createChannel.namePlaceholder")}
        disabled={isLoading}
        id="create-channel-name"
        required
      />
      <input data-testid="create-channel-name-input" type="hidden" value={name} readOnly />

      <TextInput
        label={t("createChannel.slugLabel")}
        value={slug}
        onChange={onSlugChange}
        placeholder={t("createChannel.slugPlaceholder")}
        disabled={isLoading}
        id="create-channel-slug"
        required
      />
      <input data-testid="create-channel-slug-input" type="hidden" value={slug} readOnly />

      <TextArea
        label={t("createChannel.descriptionLabel")}
        value={description}
        onChange={setDescription}
        placeholder={t("createChannel.descriptionPlaceholder")}
        disabled={isLoading}
        rows={2}
        id="create-channel-description"
      />
      <input data-testid="create-channel-description-input" type="hidden" value={description} readOnly />

      <div className="flex flex-col gap-2">
        <p id="create-channel-visibility-label" className="text-secondary font-sans font-medium text-fg">
          {t("secret.create.visibilityLabel")}
        </p>
        <RadioList
          aria-label={t("secret.create.visibilityLabel")}
          data-testid="create-channel-visibility"
          value={visibility}
          onChange={(v) => setVisibility(v === "secret" ? "secret" : "public")}
          options={[
            {
              value: "public",
              label: t("secret.create.public"),
              detail: isAdmin
                ? t("secret.create.publicDetail", { group: currentGroup.name })
                : t("secret.create.publicAdminsOnly"),
              disabled: !isAdmin || isLoading,
            },
            {
              value: "secret",
              label: t("secret.create.secret"),
              detail: t("secret.create.secretDetail"),
              disabled: isLoading,
            },
          ]}
        />
        <p data-testid="create-channel-visibility-fixed" className="text-secondary text-muted">
          {t("secret.create.fixed")}
        </p>
      </div>

      {secret && (
        <div className="flex flex-col gap-2" data-testid="create-channel-members">
          <p className="text-secondary font-sans font-medium text-fg">{t("secret.create.membersLabel")}</p>
          <p className="text-secondary text-dim">{t(isAdmin ? "secret.create.membersHintRoles" : "secret.create.membersHint")}</p>
          <SecretMemberPicker
            groupId={currentGroup.id}
            exclude={exclude}
            selected={memberIds}
            onChange={setMemberIds}
            disabled={isLoading}
            emptyLabel={t("secret.create.membersNone")}
            ariaLabel={t("secret.create.membersLabel")}
            testId="create-channel-member-picker"
            roles={{ selected: roleIds, onChange: setRoleIds }}
          />
        </div>
      )}

      {error && (
        <p data-testid="create-channel-error" className="text-secondary font-mono text-danger">
          {error}
        </p>
      )}

      <FormActions>
        <Button
          data-testid="create-channel-submit-button"
          type="submit"
          isLoading={isLoading}
          loadingText={t("createChannel.submitting")}
        >
          {t("createChannel.submit")}
        </Button>
      </FormActions>
    </PageColumn>
  );
});
