# Łatki na Servo

Kopie crate'ów Servo z własnymi poprawkami, podpięte w
`native/engine-servo/Cargo.toml` przez `[patch.crates-io]`. Cargo bierze je
zamiast wersji z crates.io, więc reszta Servo zostaje bez zmian.

Zasady:

- każda kopia to dokładnie ta wersja, której używa Servo (patrz `Cargo.lock`);
  przy podbijaniu Servo trzeba skopiować nową wersję crate'a i przenieść łatki,
- każda zmiana w kodzie jest oznaczona komentarzem `LumiWeb patch`
  (`grep -rn "LumiWeb patch" native/patches`) i opisana poniżej,
- poprawki, które mają sens dla wszystkich, warto zgłosić do Servo; po ich
  przyjęciu kopię się usuwa.

Uwagi praktyczne: zmiana w `servo-script` to ok. 5 min przebudowy (wydanie),
a cargo pokazuje ostrzeżenia z kodu Servo, bo crate'y z lokalnej ścieżki nie
są wyciszane jak te z crates.io. To szum, nie nasze błędy.

## servo-script 0.9.0

### Skrypty użytkownika uruchamiane dwa razy

Plik `dom/userscripts.rs`. Servo uruchamia skrypty użytkownika (u nas: compat.js,
interventions.js, skrypty wtyczek), gdy `<head>` trafia do drzewa, i to każdy `<head>`.
Dokumenty pomocnicze, które strona tworzy sama (`document.implementation.createHTMLDocument()`,
np. jQuery przy starcie), mają to samo okno, więc wszystko wykonywało się drugi raz na
stronie (wtyczki widziały podwójne wywołania). Poprawka: tylko `<head>` dokumentu, który
jest wyświetlany (ma browsing context) i jest jego głównym `<head>`.

### Ikony SVG

Plik `dom/svg/svgsvgelement.rs` (+ pole i jedna funkcja w `dom/window/window.rs`).

Servo rysuje `<svg>` osadzone w stronie tak, że serializuje jego poddrzewo do
osobnego obrazka `data:image/svg+xml` i rasteryzuje go jak plik SVG. Wynikały
z tego trzy błędy, przez które np. prawie żadna ikona YouTube się nie rysowała:

1. **Brak CSS strony w obrazku.** Kolory nadane klasą (`.ikona { fill: red }`)
   albo przez `fill: currentColor` ginęły, ikony wychodziły czarne.
   Poprawka: `inline_computed_styles` wpisuje każdemu elementowi kopii wyliczone
   wartości własności malowania (`fill`, `stroke`, `color`, krycie itd., lista w
   `INLINED_SVG_PROPERTIES`) jako atrybut `style`.
2. **Podwójne `xmlns`.** Znacznik `<svg xmlns="…">` sparsowany jako HTML
   (tak YouTube buduje ikony) ma `xmlns` jako atrybut, a serializer XML dopisuje
   deklarację drugi raz. Powstały XML jest błędny i ikona się nie ładuje, bez
   żadnego komunikatu. Poprawka: `strip_xmlns_attributes` usuwa te atrybuty z
   kopii, bo serializer deklaruje przestrzenie nazw sam.
3. **Nieaktualny obrazek po zmianie stylu.** Skoro obrazek ma wpisane style, musi
   się odświeżyć, gdy te się zmienią (arkusz CSS doczytany później, zmiana klasy,
   `:hover`). Poprawka: okno pamięta zserializowane `<svg>`
   (`Window::serialized_svgs`) i po każdym reflow wywołuje
   `invalidate_if_restyled`. Najpierw tanio porównuje wskaźnik `Arc` stylu, a
   wartości tylko wtedy, gdy styl się zmienił. Porównywany jest styl samego
   `<svg>`: zmiana dotykająca tylko kształtów w środku nie zostanie zauważona.

### Ustawienia stron (JavaScript, canvas, schowek, WebRTC)

Te łatki czytają ustawienia z crate'a `lumi-sitepolicy` (`native/sitepolicy`, dopisany do
zależności w `Cargo.toml` kopii). Servo działa w jednym procesie, więc mapa ustawień, którą
UI wypełnia przez `lw_engine_set_site_setting`, jest tą samą mapą, którą widzi tu kod stron.

- `dom/document/document.rs`, `scripting_enabled()`: zwraca `false`, gdy dla hosta
  dokumentu zablokowano „js”. Strona ładuje się bez skryptów, jak z wyłączonym JS.
- `dom/html/embedded_content/htmlcanvaselement.rs`, `origin_is_clean()`: przy zablokowanym
  „canvas” płótno udaje „brudne”, więc `toDataURL` i `toBlob` rzucają `SecurityError`
  (to samo co dla obrazków z innej domeny). Chroni przed odciskiem palca z canvas.
- `dom/canvas/2d/canvas_state.rs`, `get_image_data`: to samo dla `getImageData`.
- `dom/clipboard/clipboard.rs`: `readText` i `writeText` odrzucają obietnicę z
  `NotAllowedError`, gdy zablokowano „clipboard”. Kopiowanie i wklejanie przez użytkownika
  (Ctrl+C/V) działa dalej, bo nie idzie przez to API.
- `dom/webrtc/rtcpeerconnection.rs`, konstruktor: `NotAllowedError`, chyba że strona ma
  zezwolenie na „webrtc”. Domyślnie zablokowane, bo WebRTC zdradza lokalny i publiczny IP.

## servo-net 0.9.0

### Strony wtyczek bez CORS (jak w Firefoksie)

Pliki `protocols/mod.rs` i `fetch/methods.rs`. Firefox pozwala stronom wtyczki (tło,
okienko, ustawienia) pobierać strony, do których manifest prosi o dostęp
(`host_permissions`), bez CORS i z ciasteczkami tych stron. Tak działa np. Proton Pass
(`fetch("https://pass.proton.me/api/…", {credentials: "include"})` z tła). W Servo takie
zapytanie z pochodzenia `moz-extension://…` kończyło się błędem CORS.

Poprawka: `ProtocolHandler` ma nową metodę `allows_fetch_without_cors(request)`
(domyślnie `false`), a `main_fetch` traktuje zapytanie http(s) jak zapytanie z tego
samego pochodzenia, gdy handler schematu, z którego pochodzi strona, się zgodzi.
Odpowiada tylko `moz-extension` (`engine-servo/src/extensions.rs`). Strony schematów
spoza listy „specjalnych” mają w Servo pochodzenie nieprzezroczyste (bez nazwy hosta),
więc wtyczkę rozpoznaje po WebView, z którego jest zapytanie (silnik pamięta, które
widoki pokazują strony wtyczek: tło, okienka, karty `moz-extension://`), i wymaga
nieprzezroczystego pochodzenia (zwykła strona w takim widoku go nie ma). Potem sprawdza
uprawnienia wtyczki (`Extension::has_host_access`).
