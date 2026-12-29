var marker = document.currentScript, cursor = marker, remaining = +marker.dataset.wakeRetry;
var observer = new MutationObserver(scan);
observer.observe(marker.parentNode, {childList:true});
function scan() {
  while (remaining && cursor.nextElementSibling) {
    cursor = cursor.nextElementSibling;
    if (cursor.rel !== "stylesheet" && !(cursor.tagName === "SCRIPT" && cursor.defer && cursor.src)) break;
    loadResource(cursor, cursor.src || cursor.href, true).catch(function (error) {
      dispatchEvent(new CustomEvent("wakeerror", {detail:error}));
    });
    remaining--;
  }
  if (!remaining || cursor.nextElementSibling) {
    observer.disconnect();
    marker.remove();
  }
}
scan();
