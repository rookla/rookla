// Sends German-speaking visitors to /de/ on their first visit; a click on
// a language link remembers the choice.
(function () {
  var KEY = "rookla-site-lang";
  var stored = null;
  try {
    stored = localStorage.getItem(KEY);
  } catch (e) {}
  var links = document.querySelectorAll("a[data-lang]");
  for (var i = 0; i < links.length; i++) {
    links[i].addEventListener("click", function (ev) {
      try {
        localStorage.setItem(KEY, ev.currentTarget.getAttribute("data-lang"));
      } catch (e) {}
    });
  }
  var page = document.documentElement.lang;
  if (stored || page !== "en") return;
  var langs = navigator.languages || [navigator.language || ""];
  if (String(langs[0]).toLowerCase().indexOf("de") === 0) {
    location.replace("/de/");
  }
})();
