# gfx: biblioteka graficzna LumiWeb (xore)

Natychmiastowe (immediate-mode) rysowanie 2D na wgpu. W każdej klatce rysujesz od nowa:

```xore
use import gfx::window;
use import gfx::canvas::Canvas;
use import gfx::color;
use import gfx::geom;
use import gfx::text;

window::init()?;
let win : window::Window = window::open("Demo", 900, 600, window::UNDECORATED)?;
let mut canvas : Canvas = Canvas::new(win)?;
let ui : usize = canvas.add_font(text::load_system("sans-serif", 400)?);

if canvas.begin(color::hex(0x0d0816)) {
    let card : geom::Rect = geom::rect(40.0, 40.0, 320.0, 180.0);
    canvas.shadow(card, 14.0, 20.0, color::hex_alpha(0x000000, 0.4));
    canvas.fill_bordered(card, 14.0, color::hex(0x1f1433), 1.0, color::hex_alpha(0xffffff, 0.1));
    canvas.text(ui, "Cześć!", 60.0, canvas.baseline(ui, 130.0, 20.0), 20.0, color::white());
    canvas.end();
}
```

Pełny przykład jest w `ui/examples/gfx_demo` (`xore run main.xore`).

## Moduły

| moduł | co jest w środku |
|---|---|
| `window` | okno, pętla zdarzeń, `set_zoom` (skala całego interfejsu) (`pump`, `next_event`), `Event`, stałe klawiszy, przycisków i kursorów, `capture` do PNG |
| `canvas` | `fill`, `fill_bordered`, `stroke`, `shadow`, `circle`, `line`, `arc`, `image`, `text`, `measure`, `push_clip`/`pop_clip` |
| `text` | `Font`: ładowanie (fontconfig), czcionki zapasowe, cache glifów w atlasie, `next_char` (UTF-8) |
| `texture` | `Texture`: tworzenie, zapis pikseli, wczytywanie i dekodowanie obrazów |
| `color` | `Color`, `hex`, `hex_alpha`, `mix`, `faded` |
| `geom` | `Rect` (`contains`, `inset`, `centered`, `intersect`…), `min_f`/`max_f`/`clamp_f` |
| `anim` | `Anim`: płynne przejścia niezależne od liczby klatek, funkcje easing |
| `palette` | rejestry kolorów i liczb, które program zmienia w trakcie działania (motyw ustawiany przez użytkownika) |
| `shader` | shader WGSL i format wierzchołka |

## Zasady

- **Jednostki:** wszystko jest w pikselach logicznych, a skalowanie HiDPI robi biblioteka.
  Tekst jest rasteryzowany w rozmiarze fizycznym, więc na każdym ekranie jest ostry.
- **Kolory:** podajesz zwykłe sRGB z alfą (jak w CSS). Przemnożenie przez alfę robi biblioteka.
- **Kształty:** to SDF (signed distance fields) w jednym shaderze, dzięki czemu rogi, ramki
  i cienie są wygładzone przy każdej skali. Cały interfejs to zwykle kilka draw calli.
  Paczka kończy się dopiero przy zmianie tekstury albo przycięcia.

## Konwencja shaderów (dla własnych pipeline'ów przez `lg_pipeline_create`)

```wgsl
struct Globals { viewport : vec4<f32> }   // szerokość px, wysokość px, skala, czas s
@group(0) @binding(0) var<uniform> globals : Globals;
@group(1) @binding(0) var tex : texture_2d<f32>;
@group(1) @binding(1) var samp : sampler;
```

Punkty wejścia to `vs_main` i `fs_main`, a wyjście ma przemnożoną alfę (premultiplied).
Format wierzchołka podajesz napisem, np. `"f32x2 f32x2 f32x4"`.
