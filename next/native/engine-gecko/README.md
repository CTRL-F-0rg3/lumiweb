# engine-gecko: plan

Backend Gecko ma eksportować to samo co `engine-servo`, czyli funkcje z
`../engine-api/lumi_engine.h`. Wtedy reszta LumiWeb nie wymaga żadnych zmian.

## Problem

Gecko jest open source, ale Mozilla nie udostępnia API do osadzania go na desktopie:

- GtkMozEmbed i XULRunner nie są rozwijane od ok. 2011,
- GeckoView działa tylko na Androidzie.

Każda droga oznacza więc pracę na kodzie Firefoksa (mozilla-central).

## Możliwe drogi (od najlepszej)

1. **libxul z backendem `widget/headless` i odczytem klatek.**
   - Gecko ma już tryb headless (`MOZ_HEADLESS`, `widget/headless`), który renderuje bez okna.
   - Dodajemy cienką bibliotekę w C++ (ten katalog), która:
     - startuje XPCOM/libxul z własnym profilem (`XRE_InitEmbedding2` / `XRE_main` z własnym `nsIAppShell`),
     - otwiera okno headless z `nsIWebBrowser` / `nsIDocShell` dla każdej karty,
     - po kompozycji kopiuje klatkę z `CompositorBridgeParent` / `DrawTarget` do pamięci
       (później przez dmabuf),
     - wstrzykuje wejście przez `nsIDOMWindowUtils.sendMouseEvent` / `sendKeyEvent` / `sendWheelEvent`,
     - zamienia zdarzenia `nsIWebProgressListener` (url, tytuł, postęp) na `lw_*`.
   - WebExtensions działają tu natywnie: `toolkit/components/extensions` to część toolkitu,
     a nie interfejsu Firefoksa. Trzeba tylko dostarczyć implementacje `tabs` i `windows`
     opisujące karty LumiWeb.
   - Koszt:
     - build mozilla-central (~40 GB, 1–2 h na 4 rdzeniach),
     - utrzymywanie łatek przy aktualizacjach Gecko.
2. **Firefox z łatkami Playwright (Juggler) jako proces obok.**
   - Juggler daje strumień klatek (screencast) i wstrzykiwanie wejścia przez protokół.
   - Szybko działa, ale klatki to JPEG, opóźnienia są większe, a każda karta to strona
     w zewnętrznym procesie.
   - Nadaje się na prototyp, nie na produkt.
3. **Zwykły Firefox sterowany przez WebDriver BiDi.**
   - Odpada: BiDi nie przesyła klatek, więc strona nie trafi do okna LumiWeb.

Rekomendacja: droga 1. Prototyp: jedna karta, renderowanie i mysz. Dopiero potem reszta API.

## Status

Nic jeszcze nie jest napisane. `../../build.sh --engine=gecko` kończy się czytelnym błędem.
