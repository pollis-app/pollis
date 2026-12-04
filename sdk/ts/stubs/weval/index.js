// ComponentizeJS imports weval when it loads but calls it only for AOT builds
// (`enableAot`), which `pollis app build` never requests.
export default async function getWeval() {
  throw new Error("weval (AOT compilation) is not available in the Pollis SDK");
}
