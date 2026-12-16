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
| Sessione e ritorno | Il [pacchetto diagnostico in QEMU](https://github.com/MVisobello/Melania-Desktop/actions/runs/48719040665) prova accesso, rendering, logout, ritorno a Labwc, downgrade e rimozione. Il [ciclo APT](https://github.com/MVisobello/Melania-Desktop/actions/runs/48707981925) prova Debian 12 e Ubuntu 24.04 nei container, senza login grafico. | Verificare in una VM Debian/Mint il selettore di sessione del gestore di accesso standard, l’avvio e il ritorno a una nuova sessione Labwc. La configurazione Greetd del collaudo non prova il selettore standard. |
| Blocco ordinario, senza sospensione | La [sessione nativa installata in QEMU](https://github.com/MVisobello/Melania-Desktop/actions/runs/49630743220), integrata con [#732](https://github.com/MVisobello/Melania-Desktop/pull/732), prova Super+L, rifiuto della password errata, ritorno alla stessa finestra Wayland ancora reattiva dopo la password corretta e nuovo accesso a Labwc, su due monitor virtuali. | Ripetere durante il collaudo integrato della sessione e su hardware reale. Questa prova non include la sospensione. |
| Blocco durante sospensione e ripresa | La [prova installata S3 in QEMU](https://github.com/MVisobello/Melania-Desktop/actions/runs/49783728636) conserva la finestra originale dietro la schermata protetta e rileva un tasto dopo il risveglio nei log del compositore. Il test si ferma prima dell’autenticazione. | Verificare password errata e corretta dopo il risveglio, ritorno degli stessi contenuti sui due monitor e reattività della stessa app. La prova S3 non certifica `s2idle` o il comportamento fisico. |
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
   Verificare che le stesse finestre tornino reattive, non solo visibili.
   Annotare la modalità predefinita tra parentesi quadre in
   `/sys/power/mem_sleep`, senza cambiarla, e riscontrare la modalità
   effettiva nel journal del tentativo. Distinguere `s2idle` e `deep`.
4. Collegare un secondo monitor e provare modalità diverse, HiDPI, rotazione,
   scollegamento e ricollegamento. Per risoluzione e orientamento provare
   Mantieni, Annulla e scadenza senza conferma. Se il pannello interno
   espone una sola frequenza, lasciarla invariata e usare le modalità
   pubblicizzate da un monitor esterno già verificato per provare le variazioni.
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
