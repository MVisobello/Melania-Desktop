# Filtro immediato nelle cartelle

Quando l'elenco di una cartella locale ha il focus, digitare un carattere stampabile attiva direttamente il campo di ricerca già disponibile nella barra. Il primo carattere non viene perso; le successive battute usano il normale editor GTK, con il consueto supporto degli input method.

Il filtro si applica al nome degli elementi nella cartella corrente, senza avviare montaggi o ricerche di rete. I risultati vengono aggiornati dal worker già cancellabile e il vecchio contenuto non resta selezionabile. **Esc** cancella il filtro e ritorna all'elenco. **Ctrl+F**, il campo percorso, i menu di rinomina e le scorciatoie di selezione e navigazione restano indipendenti. La ricerca nelle sottocartelle rimane una scelta esplicita.
