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

## Warstwy

```
ui/browser/          xore   przeglądarka: karty, pasek adresu, skróty, rysowanie
ui/lib/gfx/          xore   biblioteka graficzna: Canvas, tekst, kolory, animacje
ui/lib/lumigfx/      xore   surowe wiązania do native/lumigfx (lib.xrh)
ui/lib/engine/       xore   surowe wiązania do silnika (lib.xrh)
ui/lib/media/        xore   surowe wiązania do native/lumimedia (lib.xrh)
native/lumigfx/      Rust   okno + wejście (winit), GPU (wgpu), czcionki, obrazy
native/lumimedia/    Rust   odtwarzacze filmów: libmpv renderuje klatki do pamięci
native/engine-api/   C      lumi_engine.h: kontrakt UI <-> silnik
native/engine-common Rust   wspólna część backendów (trait Engine + eksport lw_*)
native/engine-servo  Rust   backend Servo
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
- mysz, kółko i klawiatura przekazywane do strony, kursory strony,
- skróty: Ctrl+T, Ctrl+W, Ctrl+L/F6, Ctrl+R/F5, Ctrl+Tab, Alt+←/→, Ctrl+Q,
- zaokrąglone rogi okna (przezroczyste okno; po maksymalizacji rogi są proste),
- ciemny motyw stron (`lw_engine_set_color_scheme`, w UI `theme::PAGE_SCHEME`):
  - strony z własnym ciemnym motywem dostają `prefers-color-scheme: dark`,
  - jasne strony bez niego są odwracane filtrem CSS (zdjęcia i wideo odwracane z powrotem);
    kod jest w `native/engine-servo/src/scheme.rs`,
- `LUMIWEB_CAPTURE=plik.png [LUMIWEB_CAPTURE_AFTER=s]` zapisuje klatkę okna i kończy program (do testów),
- `LUMIWEB_CONSOLE=1` wypisuje konsolę JS stron na stderr (do debugowania stron),
- Servo z GStreamerem (`<video>`/`<audio>`), WebCrypto, WebGL i brotli (`engine-servo/Cargo.toml`),
- filmy z YouTube (`ui/browser/video.xro`): Servo nie ma Media Source Extensions, więc film
  odtwarza lumimedia (libmpv + yt-dlp), a LumiWeb rysuje go w miejscu odtwarzacza strony:
  - skrypt (`PROBE`) kilka razy na sekundę pyta stronę, gdzie jest odtwarzacz, i ukrywa
    elementy YouTube, które nie mogą działać,
  - własne kontrolki w stylu YouTube: odtwórz/pauza, oś czasu (przeciąganie), głośność,
    wyciszenie, czas; klawisze spacja/k, j/l, ←/→, m (gdy nie piszesz w polu strony),
  - wymaga `yt-dlp` (`sudo pacman -S yt-dlp`); obraz maks. 720p, bo renderer libmpv
    do pamięci jest programowy,
  - nowa strona: dopisz jej adresy w `video_id` i jej odtwarzacz w `PROBE`.

## Do zrobienia

Kolejność do uzgodnienia:

- **Wygląd interfejsu.** Obecny układ jest tymczasowy (`ui/browser/layout.xro`). Szczegóły do ustalenia.
- **Wtyczki Firefoksa (WebExtensions).**
  - W Gecko obsługa jest wbudowana, trzeba tylko spiąć ją z interfejsem.
  - W Servo trzeba własnej warstwy:
    - `manifest.json`,
    - content scripts przez `UserContentManager`,
    - strona tła w ukrytym WebView,
    - API `browser.*` (storage, tabs, runtime.sendMessage, webRequest dla blokerów) w JS,
      z kanałem do Rusta.
  - Zacząć od API, których używają uBlock Origin i Dark Reader.
- **Dane ze starej wersji:** historia, zakładki, notatki, kalendarz i todo są w `../src/rust/core`
  (SQLite, C ABI `lw_*`). Biblioteka przyda się prawie bez zmian, ale nazwy funkcji kolidują
  z API silnika. Przed podłączeniem trzeba zmienić prefiks, np. na `lwc_`.
- **Sesja:** zapisywanie otwartych kart.
- **Schowek, menu kontekstowe, pobieranie plików, okna dialogowe stron** (`alert`, `<select>`, wybór pliku).
- **Emoji w kolorze:** ab_glyph rysuje tylko kontury, a Noto Color Emoji to bitmapy (CBDT).
- **Wydajność:** dmabuf zamiast kopii klatki; sprzętowy kontekst GL dla Servo
  (dziś `SoftwareRenderingContext`, czyli llvmpipe).
- **YouTube w Servo:** wyniki wyszukiwania i strona główna bywały puste (wyjątek w kodzie
  YouTube). Sprawdzić po włączeniu WebCrypto/WebGL; jeśli dalej, szukać brakującego API
  przez `LUMIWEB_CONSOLE=1`.
- **Film nad stroną** nadąża za przewijaniem z opóźnieniem ok. 0,1 s (pozycję podaje skrypt).
  Lepiej: wbudować to w silnik (pozycja elementu przy każdej klatce).
- **Wymuszony ciemny motyw** to odwracanie kolorów filtrem CSS, więc mocno nasycone kolory
  w grafikach mogą się lekko przesunąć. Lepszy sposób (jak Dark Reader „dynamic”) przyjdzie
  razem z obsługą wtyczek.
- **`stop()` w Servo:** WebView w Servo 0.9 nie ma jeszcze API do zatrzymania ładowania.

## Obejścia błędów Servo 0.9

Oba siedzą w `native/engine-servo` i są opisane w kodzie; do usunięcia, gdy Servo je naprawi.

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
- brak domknięć, więc nie ma callbacków (patrz wyżej).
