# Genre Merger
Σάρωση MP3/FLAC και συνένωση genres σε 3 βήματα:
1. **Φάκελος** – επιλέγεις τον φάκελο (σαρώνονται και οι υποφάκελοι).
2. **Genres** – τικάρεις genres και διαλέγεις: 🔀 Ένωση, ✏ Μετονομασία ή 🗑 Διαγραφή (με παράθυρο επιβεβαίωσης).
3. **Έλεγχος & Εφαρμογή** – βλέπεις πριν/μετά ανά αρχείο και γράφεις τα tags.

Αλλάζει μόνο το πεδίο genre. Log με τα παλιά genres: `genre-merge-log.json` στον φάκελο της μουσικής.

Build: `cargo run --release` · GitHub: push στο `main` → Actions → Artifacts · Release: `git tag v0.1.0 && git push --tags`.
