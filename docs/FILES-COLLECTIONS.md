# Raccolte di file

La sezione **Raccolte** in Melania Files mostra file corrispondenti a tipi scelti, presenti in una o più cartelle personali. Una raccolta è una vista virtuale: non copia, sposta, rinomina né elimina i file originali.

Seleziona **Nuova raccolta**, inserisci un nome, scegli uno o più tipi di documento, immagine, audio, video o archivio e indica fino a quattro sottocartelle locali della cartella personale. Puoi scegliere le cartelle nel selettore oppure digitare il percorso assoluto. **Salva raccolta** conserva soltanto nome, tipi e percorsi in uno stato XDG privato (file a permessi 0600). Non viene creato un indice persistente dei documenti.

La raccolta viene cercata soltanto quando la selezioni esplicitamente o scegli **Aggiorna**. La scansione dei nomi avviene fuori dal thread grafico, è cancellabile e omette file nascosti, collegamenti simbolici, eseguibili, percorsi esterni all'ambito, filesystem non locali e attraversamenti di mount. Sono previsti limiti fino a 16 raccolte, 24.000 elementi esaminati, 1.800 cartelle, 12 livelli, 8 secondi e 256 risultati per ricerca; una scansione limitata viene indicata come parziale. Le cartelle scomparse o non accessibili vengono segnalate senza sostituirle con percorsi più ampi.

**Apri file** verifica nuovamente il percorso, il tipo e l'identità del risultato prima di affidarlo all'applicazione predefinita. **Apri cartella** apre la cartella originale in Melania Files. La vista delle raccolte non offre comandi di modifica. **Rimuovi raccolta** richiede una conferma e rimuove solo la sua definizione, lasciando intatti i documenti originali, i preferiti e i file recenti.
