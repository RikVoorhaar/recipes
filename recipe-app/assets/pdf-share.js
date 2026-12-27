// Print PDFs through the system share sheet, which has Print in it. A link with
// `data-print` opens its PDF in a new tab; on a touch device that can share
// files, a tap opens the share sheet instead. The file is fetched up front
// because Safari only opens the share sheet directly from a tap, not after a
// download. Desktop share menus have no Print, so they keep the plain link.
const pdfShare = (() => {
  const files = new WeakMap();

  function supported() {
    return Boolean(navigator.canShare) && window.matchMedia("(pointer: coarse)").matches;
  }

  // The server's readable filename, from `filename*=UTF-8''...`.
  function filename(response) {
    const header = response.headers.get("content-disposition") ?? "";
    const encoded = header.match(/filename\*=UTF-8''([^;]+)/i)?.[1];
    try {
      return encoded ? decodeURIComponent(encoded) : "recipe.pdf";
    } catch {
      return "recipe.pdf";
    }
  }

  async function toFile(response) {
    return new File([await response.blob()], filename(response), { type: "application/pdf" });
  }

  // Tapping `link` shares `file` from now on, if this device can.
  function offer(link, file) {
    if (supported() && navigator.canShare({ files: [file] })) files.set(link, file);
  }

  async function prepare(link) {
    if (!supported()) return;
    try {
      const response = await fetch(link.href, { priority: "low" });
      if (!response.ok) throw new Error(`HTTP ${response.status}`);
      offer(link, await toFile(response));
    } catch (error) {
      // The link still opens the PDF, or shows why it cannot be made.
      console.error("Could not prepare the PDF", error);
    }
  }

  document.addEventListener("click", (event) => {
    const link = event.target.closest?.("a[data-print]");
    const file = link && files.get(link);
    if (!file || event.defaultPrevented) return;
    event.preventDefault();
    navigator.share({ files: [file] }).catch((error) => {
      // Cancelled, or a second tap while the share sheet is still open.
      if (["AbortError", "InvalidStateError"].includes(error.name)) return;
      console.error("Sharing failed", error);
      files.delete(link); // The next tap opens the PDF instead.
    });
  });

  for (const link of document.querySelectorAll("a[data-print]")) prepare(link);

  return { toFile, offer };
})();
