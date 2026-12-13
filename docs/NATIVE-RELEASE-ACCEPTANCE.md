# Melania nativo: criteri per il collaudo finale

Questa scheda distingue il codice verificato in un guest QEMU dal risultato
necessario per distribuire una vera sessione. **Non è un invito a eseguire il
compositore sul PC adesso.** Fino al collaudo completo, Labwc resta la sessione
predefinita e il compositore nativo resta sperimentale.

## Evidenze e lacune

| Area | Evidenza riproducibile | Da chiudere per il rilascio |
|---|---|---|
| Rendering GPU e ripresa | In una VM dedicata, le app Wayland e X11 hanno conservato la propria identità dopo S3 e prodotto nuovi fotogrammi. | Ripetere fuori da QEMU con driver e GPU fisici; verificare anche la stabilità durante uso prolungato. |
| Risoluzioni, frequenze e più schermi | La [prova QEMU della frequenza](https://github.com/MVisobello/Melania-Desktop/actions/runs/48704034750) conserva lo schermo non modificato e prova Mantieni, Annulla e scadenza. La gestione di configurazioni virtuali non copre tutte le combinazioni fisiche. | Provare almeno due schermi reali, modalità e frequenze diverse, scala mista 100%/150%, rotazione e disconnessione durante l’anteprima. Confermare il ritorno automatico a 50 secondi. |
| XWayland e recupero | Il percorso sperimentale in VM copre ridisegno dopo S3, app X11 e clipboard in fixture distinte. | Provare finestre X11 e Wayland insieme nella sessione installata; verificare fuoco, copia-incolla e ripresa dopo sospensione e disconnessione. |
| Sessione e ritorno | Il [pacchetto diagnostico in QEMU](https://github.com/MVisobello/Melania-Desktop/actions/runs/48719040665) prova accesso, rendering, logout, ritorno a Labwc, downgrade e rimozione. Il [ciclo APT](https://github.com/MVisobello/Melania-Desktop/actions/runs/48707981925) prova Debian 12 e Ubuntu 24.04 nei container, senza login grafico. | Il [collaudo grafico del pacchetto diagnostico](https://github.com/MVisobello/Melania-Desktop/actions/runs/49099998807) verifica Super+L da tastiera USB virtuale senza segnale di prova, rifiuto della password, ripristino delle stesse finestre e della tastiera su due monitor virtuali, e un nuovo accesso a Labwc. Restano da verificare il flusso ordinario di blocco e sblocco senza la modalità diagnostica, l’interazione con i componenti della sessione e il comportamento su hardware reale. |
| Consumi | I [tre confronti QEMU](https://github.com/MVisobello/Melania-Desktop/actions/runs/48726699960) confermano un risparmio CPU a riposo nella variante sperimentale, con tutti i fotogrammi attesi. | Rilevare CPU, GPU e RAM a riposo e sotto carico a parità di scena, modalità e durata. Distinguere le metriche indisponibili da quelle a zero. I dati QEMU non sono misure fisiche. |

## Un solo collaudo fisico, dopo il completamento in VM

1. Preparare un pacchetto candidato identificato dal commit, una macchina
   dedicata o un sistema di prova e il percorso di ritorno a Labwc. Prima del
   collaudo, la procedura di ritorno deve già essere passata in VM; non cambiare
   il compositor di default per provare il candidato.
2. Nella stessa sessione di collaudo, iniziare dalla [verifica non
   presentante](NATIVE-PHYSICAL-PREFLIGHT-KIT.md). Se la verifica rifiuta il
   dispositivo o non conferma le risorse attese, non proseguire con il
   rendering nativo. Il suo esito, anche se positivo, non prova un login
   o un fotogramma sul monitor.
3. Dopo aver verificato accesso e ritorno, provare le app Wayland e X11,
   il flusso ordinario di blocco e sblocco e il recupero da sospensione.
   Verificare che tornino le stesse finestre, non solo il desktop.
4. Collegare un secondo monitor e provare modalità diverse, HiDPI, rotazione,
   scollegamento e ricollegamento. Per risoluzione e orientamento provare
   Mantieni, Annulla e scadenza senza conferma.
5. Misurare i [consumi](NATIVE-RESOURCE-BASELINE.md) con carico ripetibile e
   una corrispondenza tra i fotogrammi attesi e quelli realmente visualizzati.
   Non confondere un frame richiesto o una callback con un nuovo scanout.
6. Terminare con logout e ritorno a Labwc, poi verificare aggiornamento e
   ripristino del pacchetto nello stesso ambiente di prova.

Se lo schermo resta nero, il seat non torna disponibile o un controllo di
accesso non si comporta come previsto, interrompere la prova e tornare alla
sessione conosciuta. Per il resoconto bastano commit, versione di sistema,
driver GPU, modalità dei monitor, casi riusciti/non riusciti e metriche.
Non includere password, credenziali, inventario completo o log privati.
