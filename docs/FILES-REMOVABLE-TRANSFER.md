# Trasferimenti e rimozione dei dispositivi

Melania Files mantiene visibile lo stato delle copie gestite dal piano di
trasferimento locale e delle copie GVfs verso destinazioni locali, anche
quando si cambia scheda. Se il volume è identificabile come dispositivo
a blocchi estraibile o USB tramite sysfs, prima di confermare la fine
della copia sincronizza il filesystem associato al punto di montaggio
aperto. Una sincronizzazione non riuscita resta un errore esplicito:
i risultati già pubblicati non vengono eliminati.

Durante una copia o la sincronizzazione, i comandi di smontaggio ed
espulsione sono inibiti per i volumi dello stesso drive riconosciuto
da GIO. Una richiesta di rilascio riserva atomicamente i punti di
montaggio interessati. Melania non forza mai il rilascio: attendere
la conferma di espulsione del sistema, chiudere eventuali file aperti
e completare le operazioni delle altre applicazioni prima di scollegare.
Smontare un singolo volume non equivale a espellere tutti i volumi.

Il rilevamento è intenzionalmente limitato ai dispositivi a blocchi
direttamente riconoscibili tramite gli identificativi mount/statx e
sysfs. Filesystem remoti, alcuni stack virtuali o cifrati, controller
che non dichiarano la natura estraibile e filesystem non rilevabili
non ricevono una promessa di sincronizzazione. La sincronizzazione
non garantisce la resistenza a un'interruzione fisica dell'alimentazione.
Il registro è interno al processo Files e non sostituisce le protezioni
del sistema operativo. Le scritture generiche di altre applicazioni,
le operazioni ZIP, Annulla/Ripeti e il cassetto temporaneo non sono ancora
coperte dal registro di trasferimento.

Il test dedicato crea esclusivamente un'immagine temporanea ext4 su
loopback, verifica il registro e la sincronizzazione sul mount reale,
quindi smonta e rimonta in sola lettura per confrontare i dati.
Non equivale a un collaudo con chiavetta o espulsione hardware reale.
