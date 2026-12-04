// The relay envelope format lives with the reconciler, the only code Lambda packages (its zip is
// reconciler/ alone); the verifiers here and the scripts import it through this file (#2308).
export * from "../reconciler/envelope.mjs";
