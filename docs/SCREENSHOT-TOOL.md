# Cattura schermo Melania

Nel menu Start cerca **Cattura schermo** (oppure Premi **Stamp** nella
sessione Melania con il backend labwc). La finestra si apre senza effettuare
catture. Scegli una sorgente e premi **Cattura**: la finestra si nasconde
prima della richiesta e riappare con l'immagine o con un messaggio di errore.

- Nel backend labwc, con `grim` installato, è possibile catturare tutti
  gli schermi o un singolo monitor. Con `slurp` installato è possibile
  selezionare un'area, ad esempio il contorno di una finestra visibile.
  Questa è una cattura dei pixel visibili, non una cattura privata di una
  finestra minimizzata o coperta.
- La modalità interattiva del portale desktop delega al backend la scelta
  della sorgente, inclusi finestra e area quando supportate. Le opzioni
  specifiche utilizzano le capacità pubblicate dal portale; non sostituiscono
  un'opzione non supportata con una cattura dell'intero schermo. Le ombre
  sono gestite dal portale, se offre questa personalizzazione.
- Trascina un rettangolo sull'immagine, premi **Ritaglia**, oppure
  **Ripristina originale**. **Copia immagine** scrive negli appunti.
  **Salva PNG** apre il selettore di destinazione. È necessario scegliere
  un nuovo file locale, senza sovrascrittura.

La funzione non viene attivata automaticamente, non è un servizio di cattura
e non espone un'interfaccia IPC di acquisizione. La modalità labwc verifica
il socket Wayland della sessione e lo stato di blocco del login autonomo.
Una sessione annidata di prova usa esclusivamente il suo socket privato.
Il compositore e il portale mantengono le proprie protezioni. Una richiesta
negata o annullata termina senza passare automaticamente a un altro metodo.
I dati rimangono in memoria fino a copia o salvataggio espliciti; eventuali
file restituiti dal portale rimangono sotto la sua gestione. Non sono
supportate catture arbitrarie di finestre nascoste, catture periodiche o
dell'ambiente ospitante. Il backend nativo richiede un portale compatibile:
se manca non viene simulata alcuna cattura.

Per la modalità diretta labwc installare, se mancanti, i pacchetti
`grim` e, facoltativamente, `slurp`. Per il portale installare il backend
Screenshot appropriato per la propria sessione. Le prove automatizzate
eseguono il vero frontend GTK e catturano i pixel di un compositor Wayland
annidato; il collaudo di cattura su monitor fisici resta separato.
