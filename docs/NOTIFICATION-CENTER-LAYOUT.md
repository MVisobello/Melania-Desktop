# Centro notifiche — verifica grafica

Il centro notifiche è una superficie Wayland ancorata alla barra. Il titolo,
il conteggio, Regole app e Non disturbare rimangono in alto; solo la cronologia
scorre. Le due azioni di cronologia restano in basso mentre ci sono avvisi,
senza occupare spazio quando il centro è vuoto. Il nome dell'origine mantiene
la distinzione fra eseguibile verificato e nome dichiarato non verificato;
i testi sono mostrati senza interpretare markup. I dettagli più lunghi sono
leggibili anche dal tooltip. La cronologia resta limitata come prima.

## Collaudo riproducibile con GTK reale

```sh
cargo build --release -p melania-panel -p melania-desktop-surface \
    -p melania-settings -p melania-files -p melania-notifyd \
    -p melania-notifyctl -p melania-services
bash scripts/smoke-notification-center-layout.sh
```

Richiede labwc, wlrctl, Xvfb, xvfb-run, xdotool, scrot, notify-send e busctl.
Il test usa una sessione privata, non il servizio notifiche del desktop
ospitante. Apre il centro dal segnale reale del pulsante di barra, verifica
allocazioni GTK e stati dei controlli, invia notifiche D-Bus reali, segna
lette/chiude attraverso gli stessi comandi del centro, osserva l'aggiornamento
di Non disturbare e cattura i pixel del test nelle tre modalità grafiche.
Le schermate si trovano in `reports/notification-center-*`.

Per una sola modalità/dimensione:

```sh
bash scripts/smoke-notification-center-layout.sh aero 1024 600
```

In una VM, si può anche aprire il centro dal pulsante campana e verificare la
compattezza dello stato vuoto, l'allineamento delle azioni e lo scorrimento
su più avvisi. `MELANIA_SMOKE_NOTIFICATION_LAYOUT=1` registra soltanto dimensioni,
conteggi e stato dei controlli, mai testi di notifiche. Non attivarlo per l'uso
ordinario. I test Python `test_notification_center_layout.py` controllano
contratti sorgente e separazione della grafica, ma non sostituiscono il
collaudo GTK reale. La verifica del singolo pulsante di chiusura e di Regole app
resta parte del collaudo manuale interattivo.
