import { useCallback, useState } from "react";
import * as ImagePicker from "expo-image-picker";
import { useTranslation } from "react-i18next";
import type { PickedAttachment } from "../lib/attachments";
import { pickedFromAssets } from "../lib/composerAttachments";
import { COMPATIBLE_PICK } from "../lib/pickerOptions";
import { splitByAttachmentLimit } from "../../design/attachmentLimit.ts";

/** The composer's photo and video picker, for chat and the Vault: what fits goes to `onPicked`, what is over the size limit is named in `attachNotice`. */
export function useAttachmentPicker(onPicked: (picked: PickedAttachment[]) => void) {
  const { t } = useTranslation("common");
  const [attachNotice, setAttachNotice] = useState<string | null>(null);

  const onAttach = useCallback(async () => {
    const result = await ImagePicker.launchImageLibraryAsync({
      mediaTypes: ["images", "videos"],
      allowsMultipleSelection: true,
      quality: 1,
      ...COMPATIBLE_PICK,
    });
    if (result.canceled) {
      return;
    }
    const now = Date.now();
    const { fits, tooLarge } = splitByAttachmentLimit(result.assets, (a) => a.fileSize);
    const refused = pickedFromAssets(tooLarge, now);
    setAttachNotice(
      refused.map((a) => t("composer.attachmentTooLarge", { name: a.name })).join(" ") || null,
    );
    onPicked(pickedFromAssets(fits, now));
  }, [onPicked, t]);

  const clearAttachNotice = useCallback(() => setAttachNotice(null), []);

  return { onAttach, attachNotice, clearAttachNotice };
}
