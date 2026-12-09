// The account reset's typed confirmation (#2466), as desktop's ResetConfirmPane: the email
// typed back must be the account's, ignoring case and surrounding spaces. The core checks
// it again (`reset_identity_and_recover`), so this only arms the button.
export function resetConfirmMatches(typed: string, accountEmail: string): boolean {
  const expected = accountEmail.trim().toLowerCase();
  if (!expected) {
    return false;
  }
  return typed.trim().toLowerCase() === expected;
}
