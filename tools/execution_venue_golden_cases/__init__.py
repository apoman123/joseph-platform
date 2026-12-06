# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Golden cases of ``tools/execution_venue_goldens.py``, one module per venue.

Each module's ``cases()`` returns case definitions: ``name``, ``venue``,
``credentials`` (fake), optional ``options`` and ``known`` (OMS orders the
directory returns), the scripted ``http`` answers in request order, the
scripted ``ws`` connections, and the ``steps`` (port calls) to run.
"""
