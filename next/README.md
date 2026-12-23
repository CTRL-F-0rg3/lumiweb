# LumiWeb next

Nowa wersja LumiWeb, pisana obok starej (`../src`, Vala + WebKitGTK).
Interfejs jest w **xore**, rysuje go własna biblioteka graficzna na **wgpu**,
a strony renderuje wymienny silnik: **Servo** (działa), **Gecko** (w planach).

Przeglądarka (Servo):

```
./build.sh --run https://example.com     # buduje i uruchamia
ui/build/lumiweb https://example.com     # samo uruchomienie
```

Silnik-atrapa (`stub`) służy tylko do pracy nad interfejsem: **nie wyświetla stron**, tylko
wzór testowy. Buduje się w sekundy do osobnego pliku `ui/build/lumiweb-stub`, więc nie
nadpisuje przeglądarki. W pasku adresu ma czerwoną plakietkę „silnik testowy (stub)”.

```
./build.sh --engine=stub --run
```

Pierwsza kompilacja Servo trwa około godziny (4 rdzenie). Kolejne trwają sekundy.

### Aktualizacje

`./update.sh install` pobiera kod z GitHuba (gałąź `main`), doinstalowuje brakujące
pakiety, kompiluje i przełącza na nową wersję. Wersje leżą w `~/.local/share/lumiweb/versions/`,
`current` wskazuje używaną, a `~/.local/bin/lumiweb` uruchamia ją. `./update.sh rollback`
wraca do poprzedniej. Opis jest na początku `update.sh`.

Przeglądarka sama sprawdza aktualizacje przy starcie i co 6 godzin. Gdy jakaś jest, nad
ustawieniami pojawia się kafelek ze strzałką. Kliknięcie instaluje (kompilacja idzie w tle),
po instalacji kolejne kliknięcie uruchamia nową wersję. `LUMIWEB_NO_UPDATE_CHECK=1` wyłącza
sprawdzanie. Aktualizator bierze tylko to, co jest wypchnięte na GitHuba.

Uwaga na dysk: aktualizator buduje w swoim katalogu (`~/.local/share/lumiweb/src`), więc
pierwsza aktualizacja to pełna kompilacja Servo (ok. godziny i ok. 6 GB na `target/`).
Kolejne kompilują tylko zmiany.

### Paczka dla innych

`./package.sh` buduje `dist/lumiweb-<data>-<commit>-x86_64.tar.xz` z gotową przeglądarką.
Odbiorca rozpakowuje ją i uruchamia `./install.sh`, a instrukcję ma w `README.txt`
(`packaging/`).

- `./build.sh --portable` buduje wersję przenośną:
  - xore kompiluje na ogólny procesor x86-64 (`packaging/x86-64.proc.xml`, bez AVX),
    a nie na procesor tej maszyny.
  - Rust buduje do osobnego `target/portable/` z `--remap-path-prefix`, więc ścieżki
    tego komputera nie trafiają do bibliotek, a zwykły cache zostaje.
  - Binarka szuka bibliotek tylko w `lib/` obok siebie.
- Paczka zawiera bibliotekę `libcrypto-awslc` (mało kto ją ma) i launcher `lumiweb`. Ten
  ustawia `LD_LIBRARY_PATH` i wyłącza sprawdzanie aktualizacji, bo paczka nie ma źródeł do
  przebudowania.
- `package.sh` przerywa, jeśli w paczce zostanie ścieżka tego komputera albo brakuje jakiejś
  biblioteki. Profilu, historii ani haseł do paczki nie bierze.
- Odbiorca potrzebuje glibc 2.44 lub nowszej (aktualny Arch i pochodne). `install.sh` to
  sprawdza i proponuje doinstalowanie mpv, gstreamera, czcionek i sterowników przez pacman.
- Ikona to `packaging/lumiweb.svg` („Orbita”, w kolorach motywu). Okno ma app_id `lumiweb`,
  więc pasek zadań bierze ikonę z wpisu `lumiweb.desktop`.
- Instalacja trafia do `~/.local/share/lumiweb/app` (bez sudo). Odinstalowanie:
  `uninstall.sh`, a z `--purge` także z profilem.

### Ustawienia i wygląd

Panel ustawień wysuwa się z prawej (menu → Ustawienia, `Ctrl+,`; `ui/browser/settings.xro`,
wartości w `prefs.xro`): tło i akcent (gotowe albo własne kolory), gwiazdki, skala
interfejsu, kształt kart, wyszukiwarka, strona nowej karty, powiększenie i schemat kolorów
stron, rozmiar tekstu i czcionki (interfejsu i stron), hasła, wydajność, dodatki.
Kolory motywu czyta się w czasie działania z rejestrów lumigfx (`gfx/palette.xro`).

### Wtyczki Firefoksa

Sklep jest w przeglądarce: `lumi://dodatki` (menu → Dodatki). Pokazuje polecane dodatki
z addons.mozilla.org, wyszukuje, przed instalacją wypisuje uprawnienia, a zainstalowane
można wyłączyć, otworzyć ich ustawienia albo usunąć. Przyciski wtyczek są na końcu paska
adresu (trzy pierwsze, reszta pod puzzlem); kliknięcie otwiera okienko wtyczki albo
wywołuje `action.onClicked`. Z terminala nadal działa:

```
./extensions.sh install ublock-origin-lite        # nazwa z addons.mozilla.org, link albo plik .xpi
./extensions.sh list | disable | enable | remove
```

Wtyczki leżą w `~/.local/share/lumiweb/next-profile/extensions` (albo `LUMIWEB_EXTENSIONS`),
po jednym folderze; plik `disabled` w folderze ją wyłącza. Warstwy:
- `native/lumicore/src/addons.rs`: wyszukiwanie w AMO, pobieranie (sprawdza SHA-256 z AMO),
  bezpieczne rozpakowanie, lista, włącz/wyłącz/usuń,
- `native/webext`: manifest, skrypty treści, `content_api.js` (API `browser.*`/`chrome.*`),
  `hub.rs` (wiadomości, porty, zdarzenia między tłem, okienkami i skryptami treści),
- `native/engine-servo/src/extensions.rs`: protokół `moz-extension://` (asynchroniczny),
  skrypty treści jako skrypty użytkownika Servo; `extension_api.rs`: wywołania, które
  potrzebują kart (`tabs`, `scripting`, `action`, `notifications`, `openOptionsPage`),
  strony tła w ukrytych widokach, zdarzenia kart,
- `ui/browser/addons.xro` (ekran), `ui/browser/extbar.xro` (przyciski i okienka).

Co działa: `content_scripts` (JS, CSS, dopasowania, `run_at`, `all_frames`), tło
(`background.scripts`/`page`/`service_worker` jako strona, `importScripts`),
`runtime` (sendMessage, onMessage, connect, porty, onInstalled/onStartup, getURL,
openOptionsPage), `tabs` (query, get, create, update, remove, reload, sendMessage,
executeScript, insertCSS i zdarzenia), `scripting`, `action`/`browserAction` (odznaka,
tytuł, ikona, okienko), `storage`, `i18n`, `alarms`, `notifications` (jako komunikat),
`declarativeNetRequest` (reguły statyczne, dynamiczne zapisywane w profilu, sesyjne;
`native/webext/src/rules.rs`), `management`, `permissions.contains`, `commands` (skróty
z manifestu obsługuje `ui/browser/keys.xro` → `extbar.xro`), `webNavigation.getFrame(s)`.
Skrypty treści z `world: "MAIN"` działają w świecie strony, pozostałe dostają własne
`browser`/`chrome`/`globalThis` (zmienne globalne strony nadal są wspólne). Ramki wtyczek
osadzone w stronach (np. lista podpowiedzi Proton Pass) dostają w `sender` kartę i ramkę.
Strony wtyczek (tło, okienka) mogą pobierać `fetch`em adresy z `host_permissions` bez CORS,
jak w Firefoksie: łatka `native/patches/servo-net` (`allows_fetch_without_cors`).

Sprawdzone: Dark Reader (instalacja ze sklepu, okienko, ściemnianie stron), AdBlocker for
YouTube (instaluje 37 dynamicznych reguł blokujących reklamy filmów), Proton Pass (instalacja,
okienko logowania; samo logowanie i wypełnianie trzeba sprawdzić własnym kontem).

Czego jeszcze nie ma: zdarzeń `webRequest` (blokowanie z tła, więc pełny uBlock Origin nie
blokuje; uBOL tak), `contextMenus`, `scripting.executeScript` z `frameIds` (działa tylko
w głównej ramce), `tabs.captureVisibleTab`. Ikony SVG przycisków rysują się jako litera.
## Funkcje (etap 2)

- **Sesje z wersjami** (`sessions.xro`, `lumi://sesje`, `native/lumicore/src/sessions.rs`):
  migawka to całe drzewo kart (adresy, tytuły, rodzice, grupy, zwinięte gałęzie, aktywna
  karta, miejsce na stronie). Automatyczna co minutę i przy zamykaniu (bez zmian w kartach
  nie powstaje nowa; zostaje 30 najnowszych), własna z nazwą na żądanie (zostaje do usunięcia).
  „Przywróć” zastępuje otwarte karty, „Dodaj karty” dokłada je obok. Przy starcie bez adresu
  wraca ostatnia sesja (do wyłączenia na tym samym ekranie).
- **Ciasteczka z regułami** (`cookies.xro`, `lumi://ciasteczka`, `native/engine-servo/src/sitedata.rs`):
  lista stron przechowujących dane (ciasteczka, localStorage, sessionStorage), ich ciasteczka
  z datami wygaśnięcia, usuwanie danych strony. Reguły:
  - dla strony: zachowuj (bez limitów), do zamknięcia przeglądarki, usuwaj po wyjściu ze strony,
  - dla wszystkich: najdłuższy czas życia ciasteczek (domyślnie 90 dni; dłuższe są skracane),
  - usuwanie danych stron nieodwiedzanych od 30/90/365 dni; strony nigdy nieodwiedzane
    bezpośrednio (śledzące) liczą się jako nieużywane.

  Reguły działają przy starcie, co 10 minut i przy zamykaniu; strony otwarte w kartach nie
  są czyszczone. Bez łatek Servo: używa `SiteDataManager` z Servo 0.9.
- **Usypianie kart i tryb oszczędny** (`power.xro`): uśpiona karta oddaje widok silnika
  (pamięć i procesor), a zostaje jej stan: adres, tytuł, ikona, powiększenie i miejsce na
  stronie. Po kliknięciu ładuje się na nowo i przewija tam, gdzie była. Karty w tle zasypiają
  po 5 min / 30 min / 2 godz. (ekran sesji), nigdy gdy grają film lub czekają na odpowiedź
  o uprawnienie. Przywrócona sesja startuje uśpiona, więc dużo kart nic nie kosztuje.
  Tryb oszczędny (menu) usypia po 5 min i ogranicza okno do 30 klatek/s.
  Uśpiona karta traci historię wstecz/dalej (Servo nie pozwala jej zachować).

- **Hasła** (`passwords.xro`, `lumi://hasla`, `native/lumicore/src/passwords.rs`,
  `native/engine-servo/src/logins.rs`), zrobione jak w Firefoksie:
  - szyfrowanie: losowy klucz magazynu szyfruje każdy login (nazwę i hasło, AES-256-GCM,
    z adresem strony w danych uwierzytelnionych, więc rekordu nie da się przenieść na inną
    stronę); klucz magazynu jest zaszyfrowany kluczem z **hasła głównego** (Argon2id). Bez
    hasła głównego używane jest puste (jak w Firefoksie: magazyn otwiera się sam); z nim
    hasła są nie do odczytania bez niego. „Zablokuj” zapomina klucz z pamięci,
  - strona: skrypt silnika (`logins.js`) zgłasza wysłany formularz logowania (submit, klik
    przycisku, Enter, opuszczenie strony z wpisanym hasłem) przez konsolę, z losowym znacznikiem
    na uruchomienie; silnik przyjmuje tylko zgłoszenia z pochodzenia karty (`LW_EVENT_LOGIN_SUBMITTED`),
  - UI: pasek „Zapisać hasło?” (Zapisz / Nie teraz / Nigdy tutaj), „Zaktualizować?” przy
    zmienionym haśle, samo wypełnianie, gdy strona ma jeden login (`lw_view_fill_login`),
    przycisk z kluczem w pasku adresu (lista loginów strony), „Wstaw wygenerowane hasło”
    w menu strony, ekran z wyszukiwaniem, pokazywaniem, zmianą i usuwaniem; „Nie pamiętam
    hasła” usuwa wszystko (jak reset hasła głównego w Firefoksie),
  - jeszcze nie ma: kopiowania do schowka (lumigfx nie ma schowka), importu z Firefoksa,
    logowania w ramkach innych stron niż karta.

### Kolejne etapy (uzgodnione)

3. nagłówki HTTP / łańcuch TLS / DOM na żywo, przechwytywanie HAR, porównywanie wersji
   strony lub odpowiedzi, podgląd plików, weryfikacja skryptów przed uruchomieniem,
4. kontenery izolacji, proxy/SOCKS5 dla karty lub domeny, piaskownica karty (limity),
   praca offline z kolejką żądań.

## Do zrobienia

Kolejność do uzgodnienia:

- **Wygląd interfejsu.** Obecny układ jest tymczasowy (`ui/browser/layout.xro`). Szczegóły do ustalenia.
- **Wtyczki Firefoksa, dalsze etapy** (patrz wyżej):
  - `webRequest` (blokowanie i zmiana zapytań z tła; potrzebuje oczekiwania w `load_web_resource`),
  - `contextMenus` w menu strony, `executeScript` w ramkach (`frameIds`), `captureVisibleTab`,
  - pełny osobny „świat” dla skryptów treści (dziś mają własne `browser`/`globalThis`,
    ale zmienne globalne dzielą ze stroną),
  - ikony SVG przycisków (lumigfx czyta tylko obrazy rastrowe),
  - lista sufiksów publicznych (Public Suffix List) dla reguł first/third-party.
- **Ustawienia:** pasek kart po prawej stronie (wymaga przesunięcia rysowania i stref).
- **Aktualizacje:** podpis lub tag wydania zamiast „najnowszy commit na main”; okienko
  z postępem i dziennikiem zamiast samej podpowiedzi.
- **Dane ze starej wersji:** historia, zakładki, kalendarz i todo są w `../src/rust/core`.
  Nowe dane są w `native/lumicore`; import starej historii i zakładek to osobne zadanie.
- **Pobieranie:** nie wysyła ciasteczek strony, więc pliki za logowaniem się nie pobiorą.
- **Schowek, okna dialogowe stron** (`alert`, `<select>`, wybór pliku).
- **Emoji w kolorze:** ab_glyph rysuje tylko kontury, a Noto Color Emoji to bitmapy (CBDT).
- **Wydajność:** dmabuf zamiast kopii klatki; sprzętowy kontekst GL dla Servo
  (dziś `SoftwareRenderingContext`, czyli llvmpipe).
- **YouTube:** działa wyszukiwanie, strona filmu i odtwarzanie. Strona główna bez logowania
  pokazuje tylko „Najpierw coś wyszukaj” (tak samo jak w innych przeglądarkach).
  W terminalu pojawiają się błędy `GStreamer-CRITICAL gst_bus_set_flushing`: to sprzątanie
  odtwarzacza `<video>` YouTube, który w Servo nie może ruszyć. Nie szkodzą, ale warto je
  wyciszyć (albo nie tworzyć odtwarzacza dla elementów bez źródła).
- **Film nad stroną** nadąża za przewijaniem z opóźnieniem ok. 0,1 s (pozycję podaje skrypt).
  Lepiej: wbudować to w silnik (pozycja elementu przy każdej klatce).
- **Wymuszony ciemny motyw** to odwracanie kolorów filtrem CSS, więc mocno nasycone kolory
  w grafikach mogą się lekko przesunąć. Dokładniejszy sposób daje Dark Reader,
  który instaluje się z `lumi://dodatki`.
- **`stop()` w Servo:** WebView w Servo 0.9 nie ma jeszcze API do zatrzymania ładowania.

## Obejścia błędów Servo 0.9

Te dwa siedzą w `native/engine-servo` i są opisane w kodzie; do usunięcia, gdy Servo je naprawi.
Poprawki wymagające zmian w samym Servo są w `native/patches/` (opis: `native/patches/README.md`),
m.in. ikony SVG kolorowane przez CSS (np. wszystkie ikony YouTube).

- **WebView tworzony leniwie** (`lib.rs`, `build_webview`): WebView zbudowany na
  about:blank i od razu przekierowany na adres potrafi zostać na about:blank. Dlatego
  `lw_view_create` tylko przygotowuje kontekst, a sam WebView powstaje przy pierwszym `load`.
- **Favicony SVG** (`delegate.rs`, `RETRY_SVG_FAVICON`): po zrasteryzowaniu SVG Servo
  nie wysyła ikony do embeddera. Po załadowaniu strony bez ikony ponownie ustawiamy `href`
  linków `rel=icon`, a Servo bierze gotowy raster z cache.

## Ograniczenia xore, na które trafiłem

Wszystkie mają obejścia w kodzie, opisane komentarzami:

- `match` nie przyjmuje stałych jako wzorców, więc tam jest łańcuch `if/elif`,
- argument `mut` blokuje całą zmienną, nie pole: `b.font.draw(b.canvas)` nie przejdzie.
  Dlatego czcionki należą do `Canvas` (`canvas.text(font_id, ...)`),
- listy nie mają `remove`, więc karty usuwa się przez przebudowanie listy,
- brak domknięć, więc nie ma callbacków (patrz wyżej),
- napisy tworzone w czasie działania (`f"…"`) nie są zwalniane aż do wyjścia. Dlatego
  napisy do wyświetlenia buduje się raz, przy zmianie danych (np. `Tab::blocked_label`,
  listy ekranów przy `refresh`), a nie w każdej klatce,
- `std::fs` umie tylko czytać, więc zapis plików idzie przez `native/lumicore`
  (`db::write_begin` / `write` / `write_end`),
- funkcje natywne mają własne prefiksy (`lw_` silnik, `ldb_` lumicore, `lg_` grafika…):
  wszystkie trafiają do jednej przestrzeni symboli, a np. `lc_` zajmuje już systemowa
  biblioteka leancrypto.
