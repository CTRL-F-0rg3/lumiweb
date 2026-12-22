LumiWeb — przeglądarka internetowa
==================================

Instalacja
----------
1. Rozpakuj archiwum:      tar -xf lumiweb-*.tar.xz
2. Wejdź do folderu:       cd lumiweb-*-x86_64
3. Zainstaluj:             ./install.sh

install.sh sprawdzi system, zapyta o doinstalowanie brakujących pakietów
(wideo, dźwięk, czcionki — przez pacman i sudo) i skopiuje przeglądarkę do
~/.local/share/lumiweb/app. Nic nie trafia poza twój katalog domowy oprócz tych
pakietów. Potem LumiWeb jest w menu aplikacji i pod poleceniem:  lumiweb

Można też uruchomić bez instalowania:  ./lumiweb

Wymagania
---------
- 64-bitowy Linux x86_64 z glibc 2.44 lub nowszą: aktualny Arch, CachyOS,
  EndeavourOS, Manjaro (po pełnej aktualizacji: sudo pacman -Syu)
- karta graficzna ze sterownikami Vulkan (mesa / sterownik NVIDIA)

Dane
----
Zakładki, historia i hasła są w ~/.local/share/lumiweb/next-profile.
Hasła są szyfrowane (AES-256-GCM); można ustawić hasło główne w lumi://hasla.

Aktualizacje
------------
Ta paczka nie aktualizuje się sama — nowa wersja to nowe archiwum:
rozpakuj i uruchom ./install.sh jeszcze raz (profil zostaje).

Odinstalowanie
--------------
~/.local/share/lumiweb/app/uninstall.sh            (profil zostaje)
~/.local/share/lumiweb/app/uninstall.sh --purge    (pyta o usunięcie profilu)
