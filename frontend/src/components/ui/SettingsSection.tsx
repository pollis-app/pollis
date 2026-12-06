import React from "react";

/**
 * A settings section's heading: the separator line every settings page draws under its title
 * (Preferences, Security, Voice & video, a bot). Modern reads it as written (`index.css` undoes
 * the capitals and tracking), so its string is sentence case.
 */
export const SETTINGS_SECTION_HEADING =
  "text-secondary font-mono font-medium uppercase tracking-widest text-fg pb-1 border-b border-line";

interface SettingsSectionProps {
  title: React.ReactNode;
  /** One or two plain sentences under the heading. */
  description?: React.ReactNode;
  children?: React.ReactNode;
  testId?: string;
  titleTestId?: string;
}

/**
 * One section of a settings page (#2389): the heading with its separator, an optional sentence,
 * then the section's rows, with the room under it every settings page leaves.
 */
export const SettingsSection: React.FC<SettingsSectionProps> = ({ title, description, children, testId, titleTestId }) => (
  <section className="mb-12 flex flex-col gap-4" data-testid={testId}>
    <h2 data-testid={titleTestId} className={SETTINGS_SECTION_HEADING}>
      {title}
    </h2>
    {description && <p className="text-secondary leading-relaxed text-muted">{description}</p>}
    {children}
  </section>
);
