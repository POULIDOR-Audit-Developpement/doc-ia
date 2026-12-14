-- SPDX-License-Identifier: AGPL-3.0-or-later
-- Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

-- Task 1, plan 2026-12-14-echecs-ia-abrege-annulation : statut
-- « annulée par l'utilisateur » — CHECK étendus sur analyses ET jobs
-- (l'annulation d'un job en vol ne doit PAS s'afficher `error` dans
-- l'onglet File). Miroir Rust : ResultStatus::Cancelled (types.rs).
-- Les contraintes de la migration 100 sont inline → auto-nommées
-- analyses_status_check / jobs_state_check.

ALTER TABLE analyses DROP CONSTRAINT analyses_status_check;
ALTER TABLE analyses ADD CONSTRAINT analyses_status_check
  CHECK (status IN ('pending','running','done','error','skipped','cancelled'));

ALTER TABLE jobs DROP CONSTRAINT jobs_state_check;
ALTER TABLE jobs ADD CONSTRAINT jobs_state_check
  CHECK (state IN ('pending','running','done','error','cancelled'));
