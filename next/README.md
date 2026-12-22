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
- Instalacja trafia do `~/.local/share/lumiweb/app` (bez sudo). Odinstalowanie:
  `uninstall.sh`, a z `--purge` także z profilem.

### Wtyczki Firefoksa

```
./extensions.sh install ublock-origin-lite        # nazwa z addons.mozilla.org, link albo plik .xpi
./extensions.sh list | disable | enable | remove
```

Wtyczki ładują się przy starcie z `~/.local/share/lumiweb/next-profile/extensions`.
Co już działa (`native/webext` + `native/engine-servo/src/extensions.rs`):
- `content_scripts` z JS i CSS, `matches`/`exclude_matches`/globy, `run_at`, `all_frames`,
- API w skryptach treści i na stronach wtyczki: `runtime` (id, getURL, getManifest),
  `i18n` (`_locales`, `__MSG_…__`), `storage.local/sync/session` z `onChanged`, wersja
  `chrome.*` z callbackami,
- `moz-extension://` (pliki wtyczki),
- `declarativeNetRequest`: statyczne zestawy reguł (block, allow, allowAllRequests,
  upgradeScheme, redirect). Na tym działa blokowanie w uBlock Origin Lite.

Czego jeszcze nie ma: skryptów w tle (`background`), więc też `runtime.sendMessage`,
`tabs`, `scripting`, przycisków wtyczek i ich okienek, `webRequest`, dynamicznych reguł DNR.
Dlatego uBOL blokuje zapytania, ale nie ukrywa elementów stron (to robi z tła).

## Warstwy

```
ui/browser/          xore   przeglądarka: karty, pasek adresu, skróty, rysowanie
ui/lib/gfx/          xore   biblioteka graficzna: Canvas, tekst, kolory, animacje
ui/lib/lumigfx/      xore   surowe wiązania do native/lumigfx (lib.xrh)
ui/lib/engine/       xore   surowe wiązania do silnika (lib.xrh)
ui/lib/media/        xore   surowe wiązania do native/lumimedia (lib.xrh)
ui/lib/updater/      xore   surowe wiązania do native/lumiupdate (lib.xrh)
ui/lib/data/         xore   surowe wiązania do native/lumicore (lib.xrh)
native/lumigfx/      Rust   okno + wejście (winit), GPU (wgpu), czcionki, obrazy
native/lumimedia/    Rust   odtwarzacze filmów: libmpv renderuje klatki do pamięci
native/lumiupdate/   Rust   uruchamia update.sh w tle i czyta jego postęp
native/lumicore/     Rust   dane przeglądarki w SQLite: historia (FTS5), ustawienia stron,
                            notatki, pobieranie (wątki, wznawianie, limit, SHA-256)
native/sitepolicy/   Rust   ustawienia stron w pamięci, wspólne dla silnika i łatek Servo
native/webext/       Rust   wtyczki Firefoksa niezależnie od silnika (manifest, DNR, storage…)
native/engine-api/   C      lumi_engine.h: kontrakt UI <-> silnik
native/engine-common Rust   wspólna część backendów (trait Engine + eksport lw_*)
native/engine-servo  Rust   backend Servo
native/patches/      Rust   nasze łatki na crate'y Servo (opis w README.md tam)
native/engine-stub   Rust   backend-atrapa do pracy nad UI
native/engine-gecko         plan backendu Gecko (README)
```

Zależności idą tylko w dół. UI nie wie, który silnik działa: zna tylko `lumi_engine.h`.
`build.sh` decyduje, z którą biblioteką `.so` program się zlinkuje.

### Dlaczego tak

- **xore 0.1 nie ma domknięć, wskaźników na funkcje ani zmiennych globalnych.**
  Dlatego biblioteki natywne nigdy nie wołają xore. Zdarzenia (okna i silnika) czekają
  w kolejkach, a pętla główna w `ui/browser/app.xro` sama je odbiera.
- **Granica xore ↔ natywne przepuszcza tylko proste typy:** `i32/u32/i64/u64/f32/f64`,
  adresy jako `usize` i uchwyty `u32` (0 = brak). Napisy wchodzą jako `(tekst, długość)`,
  a wychodzą jako wskaźnik ważny do następnego wywołania, więc xore od razu je kopiuje
  (`f"{...}"`).
  Typy 8/16-bitowe są zabronione, bo xore nie rozszerza znaku (`-1 as i16` dochodzi jako 65535).
- **Strona trafia na ekran jako tekstura.** Silnik renderuje poza ekranem, UI wgrywa klatkę
  do wgpu i rysuje ją jak obrazek, z zaokrąglonymi rogami i cieniem. Kopia przez pamięć to
  prosta i pewna pierwsza wersja. Docelowo powierzchnia GPU będzie współdzielona przez dmabuf.

## Co już działa

- okno bez ramki z przyciskami macOS, przeciąganiem i zmianą rozmiaru od krawędzi,
- karty po lewej, same ikony: favicon albo litera domeny, spinner ładowania, podpowiedź z tytułem,
  zamykanie (badge, środkowy przycisk, Ctrl+W),
- pasek adresu: edycja UTF-8, zaznaczanie, Enter, Esc; adres albo wyszukiwanie (DuckDuckGo),
- wstecz, dalej, odśwież/stop, pasek postępu, link pod kursorem,
- mysz, kółko (przewijanie) i klawiatura przekazywane do strony, kursory strony,
- skróty klawiszowe i gesty myszy, do zmiany w plikach (niżej),
- zaokrąglone rogi okna (przezroczyste okno; po maksymalizacji rogi są proste),
- wygląd jak motyw „Ash” z Firefoksa (ciemny): szary gradient przez całe okno
  (`theme::frame_stops`, rysowany przez `Canvas.gradient`), przezroczysty pasek kart i
  ciemniejszy pasek narzędzi na nim; nad gradientem i na ekranach LumiWeb delikatne gwiazdy
  (`browser/backdrop.xro`, stałe miejsca, nie skaczą przy zmianie rozmiaru okna); karty
  w okrągłych tarczach z obwódką (aktywna: niebieska); wszystkie kolory są w `ui/browser/theme.xro`,
- ciemny motyw stron (`lw_engine_set_color_scheme`, w UI `theme::PAGE_SCHEME`):
  - strony z własnym ciemnym motywem dostają `prefers-color-scheme: dark`,
  - jasne strony bez niego są odwracane filtrem CSS (zdjęcia i wideo odwracane z powrotem);
    kod jest w `native/engine-servo/src/scheme.rs`,
- `LUMIWEB_CAPTURE=plik.png [LUMIWEB_CAPTURE_AFTER=s]` zapisuje klatkę okna i kończy program (do testów),
- `LUMIWEB_RUN=reader,site-panel [LUMIWEB_RUN_AFTER=s]` wykonuje polecenia, jedno na sekundę,
  jakby wybrał je użytkownik: nazwy jak w `skroty.conf` albo `numer:argument` dla poleceń
  wewnętrznych z `actions.xro` (np. `142:5` rozwija 6. stronę na ekranie ciasteczek). Razem
  z `LUMIWEB_CAPTURE` pozwala sprawdzić panele i ekrany bez klikania,
- `LUMIWEB_CONSOLE=1` wypisuje konsolę JS stron na stderr (do debugowania stron; zgłoszenia
  logowań menedżera haseł nigdy tam nie trafiają),
- `LUMIWEB_PERF=1` co sekundę wypisuje, ile klatek narysowało okno i ile dała strona, ile
  trwało rysowanie i pobranie klatki strony oraz najdłuższy obrót pętli (opóźnienie wejścia);
  na starcie też, która karta graficzna renderuje strony i ile Hz ma ekran,
- płynność: okno pokazuje klatki bez czekania na vsync (Mailbox, 1 klatka w kolejce) i rysuje
  najwyżej raz na odświeżenie ekranu (bez kręcenia pętli); klatka strony jest renderowana od
  razu po `FRAME_READY`, a czytana z GPU dopiero przed rysowaniem okna, do jednego bufora
  (`engine-servo/src/readback.rs`); kółko myszy przewija płynnie jak w Firefoksie
  (`browser/smooth.xro`, ok. 150 ms), touchpad bez zmian,
- `LUMIWEB_PROFILE=katalog` używa innego profilu niż `~/.local/share/lumiweb/next-profile`
  (testy, które coś zapisują, np. hasła),
- Servo z GStreamerem (`<video>`/`<audio>`), WebCrypto, WebGL i brotli (`engine-servo/Cargo.toml`),
- uzupełnienia silnika Servo (`native/engine-servo/src/`):
  - `features.rs`: włączone API, które Servo ma, ale trzyma wyłączone jako „eksperymentalne”
    (IntersectionObserver, IndexedDB, Web Animations, FontFace, CSS `aspect-ratio`,
    container queries…). Bez IntersectionObservera YouTube nie rysował list filmów,
  - `compat.js`: brakujące standardowe API napisane w JS na bazie tego, co Servo ma
    (`requestIdleCallback`, `scheduler.postTask`, `checkVisibility`, `navigator.locks`…),
  - `interventions.js`: poprawki dla konkretnych stron, jak „webcompat interventions”
    w Firefoksie (YouTube: wyniki wyszukiwania czekały na reklamy, które nie ruszą),
  - `LUMIWEB_USER_SCRIPT=plik.js` wstrzykuje własny skrypt do każdej strony; razem
    z `LUMIWEB_CONSOLE=1` służy do szukania, czego stronie brakuje,
- filmy z YouTube (`ui/browser/video.xro`): Servo nie ma Media Source Extensions, więc film
  odtwarza lumimedia (libmpv + yt-dlp), a LumiWeb rysuje go w miejscu odtwarzacza strony:
  - skrypt (`PROBE`) kilka razy na sekundę pyta stronę, gdzie jest odtwarzacz, i ukrywa
    elementy YouTube, które nie mogą działać,
  - własne kontrolki w stylu YouTube: odtwórz/pauza, oś czasu (przeciąganie), głośność,
    wyciszenie, czas; klawisze spacja/k, j/l, ←/→, m (gdy nie piszesz w polu strony),
  - wymaga `yt-dlp` (`sudo pacman -S yt-dlp`); obraz maks. 720p, bo renderer libmpv
    do pamięci jest programowy,
  - nowa strona: dopisz jej adresy w `video_id` i jej odtwarzacz w `PROBE`.

## Funkcje (etap 1: codzienne)

Wszystko rysowane w xore, bez stron HTML. Każde polecenie ma numer w
`ui/browser/actions.xro` i jedną funkcję `actions::run`, więc przycisk, menu, skrót i gest
robią dokładnie to samo. Klikalne elementy rejestrują się podczas rysowania jako strefy
(`ui/browser/ui.xro`), więc nie ma osobnej geometrii do pilnowania.

- **Drzewo kart i grupy** (`tree.xro`, `sidebar.xro`): karta otwarta z innej (link w nowej
  karcie, okienko strony, „Powiel kartę”) jest jej dzieckiem. Gałęzie można zwijać i zamykać
  w całości. Grupy mają nazwę i kolor; „Grupuj karty według stron” łączy karty tej samej
  domeny. Pasek kart rozwija się po chwili trzymania na nim myszy, a przypięty (szpilka,
  Ctrl+B) zostaje szeroki i odsuwa stronę. Prawy przycisk na karcie lub grupie otwiera menu.
- **Bloker reklam i śledzenia** (`native/engine-servo/src/blocker.rs`, `native/webext/src/dnr/abp.rs`):
  listy EasyList, EasyPrivacy i polskie filtry (`<profil>/filters/lists.txt`, odświeżane co
  4 dni). Blokuje żądania (ok. 7 µs na żądanie przy 114 tys. reguł) i ukrywa elementy (CSS).
  Liczba zablokowanych żądań jest na tarczy w pasku adresu. `LUMIWEB_NO_BLOCKER=1` go wyłącza.
- **Uprawnienia dla domen** (tarcza w pasku adresu, ekran `lumi://strony`): JavaScript, bloker,
  kamera, mikrofon, lokalizacja, powiadomienia, odczyt obrazu canvas, schowek dla skryptów,
  WebRTC (domyślnie zablokowany, bo zdradza IP). Ustawienie dla domeny obejmuje subdomeny.
  Pytania stron pokazuje pasek nad stroną (Zezwól / Tylko teraz / Blokuj). Część wymaga
  łatek w Servo (`native/patches/README.md`).
- **Historia z wyszukiwaniem** (Ctrl+H, `lumi://historia`): szuka w tytułach, adresach i treści
  stron (pełny tekst, bez polskich znaków też: „zolw” znajdzie „żółw”), filtry czasu
  i domen, `site:domena` w polu wyszukiwania, usuwanie wpisu lub całej domeny.
- **Pobieranie** (Ctrl+J, `lumi://pobrane`): linki do plików pobierają się same, inne z menu
  strony. Wstrzymywanie, wznawianie (także po zamknięciu przeglądarki), limit prędkości,
  suma SHA-256 i jej sprawdzanie. Postęp widać na kafelku w pasku kart.
- **Tryb czytelnika** (F9, przycisk w pasku adresu): tekst artykułu wyciągnięty na miejscu,
  bez sieci, eksport do Markdown, HTML lub tekstu w folderze pobranych.
- **Notatki** (przycisk w pasku adresu, `lumi://notatki`): przypięte do adresu albo do
  elementu strony (wybierany kliknięciem, zapamiętany jako selektor CSS). Element z notatką
  jest na stronie podkreślony.
- **Skróty i gesty** (`keys.xro`, lista: `lumi://skroty`). Gest: prawy przycisk na stronie
  i kreski (domyślnie ← wstecz, → dalej, ↑↓ odśwież, ↓→ zamknij kartę, ↓↑ nowa karta).
  Prawy klik bez ruchu otwiera menu strony, Shift + prawy klik idzie do strony.
  Własne ustawienia, jedno na linię:

  ```
  ~/.config/lumiweb/skroty.conf    ctrl+shift+t = reopen-tab
                                   ctrl+w = none            # usuwa skrót
  ~/.config/lumiweb/gesty.conf     DR = close-tab           # L R U D
  ```

  Nazwy poleceń są w `actions::name_of`.

Dane są w `~/.local/share/lumiweb/next-profile/lumiweb.db` (SQLite).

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
- **Wtyczki Firefoksa, dalsze etapy** (podstawy działają, patrz wyżej):
  - skrypty w tle: ukryty WebView na `moz-extension://…/` z wygenerowaną stroną tła,
  - komunikacja `runtime.sendMessage`/`connect` między skryptami treści a tłem
    (kanał: `__lumiweb/api` w protokole wtyczek, odpowiedzi przez `evaluate_javascript`),
  - `tabs`, `scripting` (uBOL: filtry kosmetyczne), dynamiczne reguły DNR,
  - przyciski wtyczek w interfejsie i ich okienka; strona z listą wtyczek zamiast skryptu,
  - osobny „świat” dla skryptów treści (dziś dzielą zmienne globalne ze stroną),
  - lista sufiksów publicznych (Public Suffix List) dla reguł first/third-party.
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
  w grafikach mogą się lekko przesunąć. Lepszy sposób (jak Dark Reader „dynamic”) przyjdzie
  razem z obsługą wtyczek.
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
