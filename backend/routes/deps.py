# SPDX-License-Identifier: MIT
# Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

"""Dépendances FastAPI d'authentification doc-ia — déléguées au socle
(messages 401/403 byte-exact fournis par ``hub_socle.auth``).

- ``require_service_account`` : endpoints M2M partagés (type service) ;
- ``autorise_console`` : gate COMPOSITE des routes réutilisables en M2M
  (models/reprocess/cancel) : token OBLIGATOIRE (absent/invalide → 401
  socle, parité admin.rs), puis service-account **OU** rôle app ≥ admin —
  refus → 403 ``Rôle insuffisant. Requis: admin, Actuel: <rôle>`` (rôle
  absent → ``aucun``), byte-exact socle.
"""
from fastapi import Depends, HTTPException, status
from hub_socle.auth import (
    ROLE_MAPPING,
    TokenPayload,
    get_current_user,
    require_service_account,
)
from hub_socle.config import get_settings


async def autorise_console(user: TokenPayload = Depends(get_current_user)) -> TokenPayload:
    """Gate composite (parité admin.rs l.126-131) : le token est
    OBLIGATOIRE — absent ou invalide → 401 socle (ré-authentifier) ; sinon
    service-account OU rôle app ≥ admin."""
    if user.is_service_account():
        return user
    slug = get_settings().APP_SLUG
    role = user.get_app_role(slug)
    if user.get_app_role_level(slug) >= ROLE_MAPPING["admin"]:
        return user
    role_name = role or "aucun"
    raise HTTPException(
        status_code=status.HTTP_403_FORBIDDEN,
        detail=f"Rôle insuffisant. Requis: admin, Actuel: {role_name}",
    )
