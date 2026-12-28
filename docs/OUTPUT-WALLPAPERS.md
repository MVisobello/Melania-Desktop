# Sfondi su più schermi

In **Impostazioni → Scrivania e sfondo**, seleziona il layout:

- stesso sfondo su tutti gli schermi: conserva immagine e adattamento comuni;
- sfondo diverso per schermo: scegli un'immagine locale per ogni connettore
  riconosciuto; un campo vuoto usa l'immagine comune;
- panorama: l'immagine comune viene adattata al rettangolo che comprende
  le superfici logiche, poi ciascuno schermo mostra la propria regione.
  Ritaglio, contenimento e riempimento seguono l'opzione di adattamento comune.

Applica il layout per schermi. La configurazione è separata dalle preferenze
generali; un nuovo schermo senza profilo usa lo sfondo comune. Il profilo è
associato al connettore e alle informazioni hardware fornite dal compositore,
non alla posizione nella lista; può essere necessario impostarlo nuovamente
se si usa un altro connettore oppure se cambiano i dati esposti dal driver.
Connettori senza identità non ambigua non vengono associati a immagini
individuali. La configurazione è locale e non contiene contenuti delle foto.

Il desktop interattivo conserva un solo insieme di icone e il suo normale
comportamento. Le superfici aggiuntive sono solo sfondi, senza duplicare le
icone, modificare il pannello o alterare blocco schermo e sessione ospitante.
Gli schermi vengono rilevati nuovamente quando cambiano geometria o
connessione, senza riavviare il desktop. L'osservatore Wayland legge gli
eventi degli schermi abilitati senza inviare richieste di riconfigurazione. Rimuovere i profili non elimina
immagini o file personali.

La funzione è disponibile nella sessione indipendente labwc. La modalità
nativa sperimentale ammette attualmente un'unica superficie desktop: qui
rimane lo sfondo comune e non vengono create superfici aggiuntive.
La prova automatica separata usa due uscite virtuali del compositore e
confronta i pixel reali acquisiti, anche durante disattivazione e riattivazione.
Risoluzioni fisiche eterogenee, cambio del monitor principale e hotplug
hardware devono comunque essere verificati nel collaudo fisico.

Sono ammesse immagini PNG/JPEG/WebP/BMP fino a 40 MB e 32 megapixel,
con massimo otto profili. Layout virtuali oltre i limiti di rendering
tornano all'immagine comune invece di allocare superfici eccessive.
