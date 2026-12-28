# Notifiche per applicazione

Il centro notifiche offre il collegamento **Regole app** alla pagina
Impostazioni → Notifiche. Le applicazioni che hanno inviato un avviso
ordinario e la cui origine può essere verificata compaiono nell'elenco
aggiornabile. L'interruttore consente o disattiva gli avvisi ordinari futuri
di quel mittente; le notifiche già ricevute rimangono nella cronologia.
Non disturbare mantiene il comportamento separato.

L'identità è il percorso esatto dell'eseguibile ottenuto dalle credenziali
della connessione sul bus di sessione e verificato tramite procfs. Il nome
dichiarato nelle notifiche non determina la regola. Gli interpreti, i
launcher condivisi, gli agenti di sistema e autenticazione e le origini non
verificabili (inclusi altri namespace di mount) non sono silenziabili.
Gli avvisi urgenti e quelli con categoria di sistema, sicurezza, dispositivo,
rete, energia o autenticazione documentata rimangono consentiti. Un mittente
che dichiara un'urgenza non riconosciuta viene lasciato passare; nessun tentativo
di inferire la gravità dai contenuti del messaggio.

Le regole sono salvate atomicamente nella directory privata
`$XDG_CONFIG_HOME/melania/notification-rules/` (o `~/.config`), come
insieme limitato di 64 percorsi, senza memorizzare titoli o testi. La
directory è 0700, il file 0600. Se la configurazione è illeggibile o non
valida, il demone non blocca notifiche in base a regole incerte. Il percorso
può cambiare quando si sposta o aggiorna l'app; non è promessa l'identità
universale di tutte le applicazioni che condividono un eseguibile.

Il collaudo isolato usa veri mittenti D-Bus distinti, gli interruttori GTK
e il centro notifiche in esecuzione. Verifica blocco e riattivazione,
applicazione distinta con identico nome dichiarato, avvisi importanti,
persistenza dopo il riavvio del demone e contatore del pannello.
