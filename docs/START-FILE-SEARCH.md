# Ricerca file nel menu Start

L'indicizzazione dei nomi è facoltativa e disattivata per impostazione
predefinita. In **Impostazioni → Privacy e sicurezza → Ricerca file nel menu
Start** è possibile attivarla, scegliere le cartelle personali da consultare e
richiedere l'aggiornamento dell'indice.

La ricerca riguarda i nomi di file e cartelle locali; non apre né analizza i
documenti. L'indice rimane nella memoria del pannello, non viene scritto su
disco né trasmesso. La disattivazione, il cambio di ambito o la richiesta di
aggiornamento annullano il lavoro precedente e cancellano i risultati obsoleti.

Le categorie selezionabili sono Documenti, Download, Scrivania, Immagini,
Musica e Video. Cartelle nascoste, collegamenti simbolici, filesystem remoti e
attraversamenti di mount sono esclusi. La radice della cartella personale non
viene mai indicizzata per intero. I limiti sono 30.000 nomi, 3.000 cartelle,
100.000 elementi esaminati, 12 livelli e 12 secondi per indicizzazione; se
raggiunti, l'indice viene segnalato come parziale.

Il menu Start mantiene la ricerca delle applicazioni, delle impostazioni e
delle cartelle principali. Quando l'indice è attivo, dai due caratteri mostra
una sezione separata con al massimo 30 risultati pertinenti. L'apertura di
un risultato verifica nuovamente il percorso e l'ambito autorizzato; per un
eseguibile o un launcher viene aperta la cartella contenente il file, senza
eseguire il file. Le ricerche più recenti sostituiscono quelle precedenti e
l'indicizzazione lavora su un worker, fuori dal thread grafico.

I test verificano configurazione, limiti, esclusioni, cancellazione e
apertura di un risultato reale su file temporanei.
