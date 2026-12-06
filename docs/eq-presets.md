# EQ Presets — inventaire, provenance et licences

Ce document regroupe la provenance des presets EQ présents dans `docs/EQ-presets/`.

## 1. Catalogue officiel AutoEQ (`official/auto_eq.db`)

- **Origine** : extrait de `assets/auto_eq.db` de l'APK Poweramp (`com.maxmpz.audioplayer`, `build-1037-uni`, version code `1037009`).
- **SHA-256** :
  - APK source : `067f7d47e38a7be21f4123d6761f110904dafa97b933d043c7f07a82061e4047`
  - `auto_eq.db` : `a446c0223ff9d89013ca6d05bd3e54ee80347dd2ae5492011351856e50e85eae`
- **Contenu** : 20 531 lignes dans la table `eq_presets` (`_id`, `name`, `meta`, `parametric`, `data_blob`) — 10 267 graphiques (blobs `PaP\x01` de 420 octets) et 10 264 paramétriques (blobs de 236 octets), 7 267 noms de profils (`user_version` SQLite = 1032).
- **Note légale** : la licence de redistribution de cette base n'a pas été établie ; ne pas republier ces données sans vérification.
- **Note** : les 5 presets intégrés (`Flat`, `Bass`, `Treble`, `Vocal`, `Rock`) sont des placeholders locaux, pas des copies de Poweramp.

## 2. Pack communautaire PA-CEQ 3.01 (`community/PA-CEQ-3.01.json`)

- **Origine** : [PA-CEQ release 3.01](https://github.com/Bronya-Rand/PA-CEQ/releases/tag/3.01) (archive `PA-CEQ.3.01.zip`, SHA-256 `7ce9a279a02ea3b89dcc8f9b1e00886b9d483aa630171c3b81b417de382f7cc1`, téléchargée le 2026-12-05).
- **Licence** : GPL-3.0 (voir [`EQ-presets/community/LICENSE`](EQ-presets/community/LICENSE)).
- **Contenu** : tableau JSON réunissant les deux presets de la release :
  1. `PA-CEQ 3.0` (graphique 12 bandes)
  2. `PA-CEQ 3 Parametric` (paramétrique 8 bandes)

## 3. Intégration au build

`build.rs` et `src/eq_browser.rs` embarquent `docs/EQ-presets/official/auto_eq.db` et `docs/EQ-presets/community/PA-CEQ-3.01.json` directement dans les binaires compilés.
