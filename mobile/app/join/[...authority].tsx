// `pollis://join/<host>#<secret>` (#2401). The root layout has already handed the link to the
// core and kept it (`lib/joinLinks.ts`); this route exists so the router has somewhere to land,
// and goes straight on to the boot router. The join screens come with #2410.

import { Redirect } from "expo-router";
import { useThemeRerender } from "../../components/theme";

export default function JoinLinkRoute() {
  useThemeRerender();
  return <Redirect href="/" />;
}
