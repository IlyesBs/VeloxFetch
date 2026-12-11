/*
 * VeloxFetch extension: "hold Shift while you click a link and the browser downloads it".
 *
 * Registered at run time, only while the extension takes over the browser's downloads. It changes nothing on the page:
 * it neither stops nor alters the click. When the user clicks a link or a button with Shift held, it tells the
 * background script, which then leaves the download that follows to the browser.
 *
 * Only real clicks count (`isTrusted`): a page can neither make one nor see that this script is here. The link's address
 * is sent so that the right download is left alone; the background script forgets it within a minute.
 */
"use strict";

(function () {
  // The pages already open get the file when it is registered: never twice in one page.
  if (self.__veloxBrowserKey) return;
  self.__veloxBrowserKey = true;
  var ext = typeof browser !== "undefined" ? browser : chrome;

  /** What was clicked, if it can start a download: { url } for a link, {} for a button, else null. */
  function target(event) {
    var path = event.composedPath();
    for (var i = 0; i < path.length; i++) {
      var el = path[i];
      if (!el || typeof el.matches !== "function") continue;
      if (el.matches("a[href], area[href]")) return { url: String(el.href) };
      if (el.matches("a, button, summary, input[type=button], input[type=submit], input[type=image], [role=button], [role=link], [role=menuitem], [onclick]")) return {};
    }
    return null;
  }

  window.addEventListener(
    "click",
    function (event) {
      if (!event.isTrusted || !event.shiftKey || event.ctrlKey || event.metaKey || event.altKey || event.button !== 0) return;
      var hit = target(event);
      if (!hit) return; // selecting text
      var message = { type: "key:browser" };
      if (/^https?:/i.test(hit.url || "") && hit.url.length <= 8192) message.url = hit.url;
      try {
        ext.runtime.sendMessage(message).then(function () {}, function () {});
      } catch (e) {
        /* the extension was updated or removed: this copy has nobody to talk to */
      }
    },
    true
  );
})();
