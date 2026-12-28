#!/usr/bin/env python3
"""Wandelt alle Sheets einer Excel-Datei (.xlsx/.xlsm) in ein JSON um.

Je Sheet wird höchstens eine Tabelle erwartet. Wie viele der ersten Zeilen
(1 bis 3) zur Überschrift gehören, wird aus dem Inhalt geschlossen: Steht in
einer Spalte unten eine Zahl oder ein Datum, oben aber Text, ist die obere
Zeile Überschrift. Das Ergebnis je Sheet wird auf stderr gemeldet; wo es keinen
Anhaltspunkt gibt, steht dort "UNSICHER".

    python scripts/xlsx2json.py daten.xlsx daten.json
    python scripts/xlsx2json.py daten.xlsx daten.json --header "Kunden=2" --header "Umsatz=1-3"

--header nennt die Excel-Zeilennummern der Überschrift. Zeilen darüber gelten
als Titel des Sheets. Ohne Sheetname gilt die Angabe für alle Sheets.

Benötigt: openpyxl
"""
import argparse
import datetime as dt
import json
import re
import sys
from collections import Counter

import openpyxl
from openpyxl.utils import get_column_letter

MAX_HEADER = 3
PLACEHOLDERS = {"-", "--", "?", "n/a", "na", "k.a.", "k. a.", "null", "#n/a", "#nv"}
NUMBER = re.compile(r"[-+]?\d[\d.,' ]*\s*[%€$]?")
DATE = re.compile(r"\d{1,2}\.\d{1,2}\.\d{2,4}|\d{4}-\d\d-\d\d.*|\d{1,2}/\d{1,2}/\d{2,4}")


def clean(value):
    """Leere Texte wie leere Zellen behandeln."""
    return None if isinstance(value, str) and not value.strip() else value


def kind(value):
    """Art eines Zellinhalts; auch als Text gespeicherte Zahlen und Daten."""
    if value is None:
        return None
    if isinstance(value, bool):
        return "bool"
    if isinstance(value, (int, float)):
        return "number"
    if isinstance(value, (dt.date, dt.time, dt.timedelta)):
        return "date"
    text = str(value).strip()
    if text.lower() in PLACEHOLDERS:
        return None
    if DATE.fullmatch(text):
        return "date"
    if NUMBER.fullmatch(text):
        return "number"
    return "code" if any(c.isdigit() for c in text) else "text"


def is_year(value):
    try:
        return 1900 <= float(value) <= 2100 and float(value) == int(float(value))
    except (TypeError, ValueError):
        return False


def header_score(row, body):
    """> 0: Zeile sieht nach Überschrift aus, < 0: nach Daten, 0: offen."""
    score = 0.0
    for col, value in enumerate(row):
        cell = kind(value)
        values = [r[col] for r in body if kind(r[col])]
        if cell is None or not values:
            continue
        expected, count = Counter(map(kind, values)).most_common(1)[0]
        if count <= len(values) / 2:
            continue
        if expected in ("number", "date", "bool"):
            if cell in ("text", "code"):
                score += 1
            elif is_year(value) and not all(map(is_year, values)):
                score += 1  # Jahreszahl als Spaltenüberschrift
            else:
                score -= 1
        elif is_year(value):
            score += 1
        elif expected == "code" and cell == "text":
            score += 0.5
        elif expected == "text" and value in values:
            score -= 0.5  # Wert kommt weiter unten nochmals vor
    return score


def is_title(index, row, merges, row_number):
    """Einzelner Text ganz links (oder über die ganze Breite verbunden)."""
    if sum(v is not None for v in row) != 1 or row[0] is None or len(row) < 2:
        return False
    spans = [m for m in merges if m[0] == row_number and m[2] > m[1]]
    return not spans or spans[0][2] - spans[0][1] + 1 >= len(row)


def detect_header(rows, merges):
    """Liefert (Anzahl Kopfzeilen, sicher?)."""
    if len(rows) == 1:
        return 1, False
    grid = [r for _, r in rows]
    body = grid[min(MAX_HEADER, len(grid) - 1):]
    candidates = grid[:min(MAX_HEADER, len(grid) - 1)]
    scores = [header_score(r, body) for r in candidates]
    count = 0
    for i, score in enumerate(scores):
        if score < 0:
            break
        if score > 0:
            count = i + 1
    if count:
        return count, True
    # Kein Typunterschied: Titel und verbundene Gruppenzeilen überspringen.
    count = 1
    while count < len(candidates):
        number, row = rows[count - 1]
        grouped = any(m[0] == number and m[2] > m[1] for m in merges)
        if not (grouped or is_title(count - 1, row, merges, number)):
            break
        count += 1
    return count, False


def column_names(header, merges, first_col):
    """Fasst mehrzeilige Überschriften zu 'Gruppe / Spalte' zusammen."""
    width = len(header[0][1])
    filled = []
    for i, (number, row) in enumerate(header):
        row = list(row)
        below = [any(r[c] is not None for _, r in header[i + 1:]) for c in range(width)]
        spans = [m for m in merges if m[0] == number and m[2] > m[1]]
        if spans:
            for _, left, right in spans:
                left, right = left - first_col, right - first_col
                for c in range(max(left, 0), min(right + 1, width)):
                    row[c] = row[left] if left >= 0 else row[c]
        else:
            for c in range(1, width):
                if row[c] is None and below[c] and below[c - 1]:
                    row[c] = row[c - 1]
        filled.append(row)

    names, used = [], set()
    for c in range(width):
        parts = []
        for row in filled:
            if row[c] is not None:
                part = " ".join(str(to_json(row[c])).split())
                if not parts or parts[-1] != part:
                    parts.append(part)
        base = name = " / ".join(parts) or f"Spalte_{get_column_letter(first_col + c)}"
        n = 2
        while name in used:
            name = f"{base}_{n}"
            n += 1
        used.add(name)
        names.append(name)
    return names


def to_json(value):
    if isinstance(value, dt.datetime):
        return value.date().isoformat() if value.time() == dt.time() else value.isoformat()
    if isinstance(value, (dt.date, dt.time)):
        return value.isoformat()
    if isinstance(value, dt.timedelta):
        return str(value)
    return value


def convert_sheet(ws, override=None):
    """Liefert (Ergebnis, Meldung) für ein Sheet."""
    rows = [(n, [clean(v) for v in r]) for n, r in enumerate(ws.iter_rows(values_only=True), 1)]
    rows = [(n, r) for n, r in rows if any(v is not None for v in r)]
    if not rows:
        return {"title": None, "headerRows": [], "columns": [], "rows": []}, "leer"

    used = [c for c in range(len(rows[0][1])) if any(r[c] is not None for _, r in rows)]
    left, right = used[0], used[-1]
    rows = [(n, r[left:right + 1]) for n, r in rows]
    merges = [(m.min_row, m.min_col, m.max_col) for m in ws.merged_cells.ranges]

    if override:
        first, last = override
        title = [r for n, r in rows if n < first]
        header = [(n, r) for n, r in rows if first <= n <= last]
        data = [r for n, r in rows if n > last]
        if not header:
            raise ValueError(f"Sheet '{ws.title}': Zeilen {first}-{last} sind leer")
        note = "vorgegeben"
    else:
        count, certain = detect_header(rows, merges)
        header, data, title = rows[:count], [r for _, r in rows[count:]], []
        while len(header) > 1 and is_title(0, header[0][1], merges, header[0][0]):
            title.append(header.pop(0)[1])
        note = "erkannt" if certain else "UNSICHER, bitte prüfen"

    names = column_names(header, merges, left + 1)
    result = {
        "title": " ".join(str(to_json(v)) for r in title for v in r if v is not None) or None,
        "headerRows": [n for n, _ in header],
        "columns": names,
        "rows": [dict(zip(names, map(to_json, r))) for r in data],
    }
    numbers = ", ".join(str(n) for n, _ in header)
    return result, f"Überschrift Zeile {numbers} ({note}), {len(names)} Spalten, {len(data)} Datenzeilen"


def count_uncached(path, values):
    """Formeln ohne gespeichertes Ergebnis je Sheet (würden sonst still zu null)."""
    formulas = openpyxl.load_workbook(path)
    missing = {}
    for ws in formulas.worksheets:
        n = sum(1 for row in ws.iter_rows() for c in row
                if c.data_type == "f" and values[ws.title][c.coordinate].value is None)
        if n:
            missing[ws.title] = n
    return missing


def parse_override(text):
    sheet, sep, span = text.rpartition("=")
    match = re.fullmatch(r"(\d+)(?:-(\d+))?", span.strip())
    if not match:
        raise argparse.ArgumentTypeError(f"'{text}': erwartet [Sheet=]ZEILE oder [Sheet=]VON-BIS")
    first, last = int(match[1]), int(match[2] or match[1])
    if first < 1 or last < first:
        raise argparse.ArgumentTypeError(f"'{text}': ungültiger Zeilenbereich")
    return (sheet if sep else None), (first, last)


def main(argv=None):
    parser = argparse.ArgumentParser(description="Excel-Datei in JSON umwandeln")
    parser.add_argument("xlsx")
    parser.add_argument("json", nargs="?", help="Zieldatei; ohne Angabe Ausgabe auf stdout")
    parser.add_argument("--header", action="append", default=[], type=parse_override,
                        metavar="[SHEET=]VON[-BIS]", help="Excel-Zeilen der Überschrift vorgeben")
    args = parser.parse_args(argv)
    for stream in (sys.stdout, sys.stderr):
        stream.reconfigure(encoding="utf-8")

    try:
        workbook = openpyxl.load_workbook(args.xlsx, data_only=True)
    except (OSError, openpyxl.utils.exceptions.InvalidFileException) as error:
        parser.exit(1, f"Fehler: {error}\n")
    overrides = dict(args.header)
    unknown = set(overrides) - {None} - {ws.title for ws in workbook.worksheets}
    if unknown:
        parser.error(f"Sheet nicht gefunden: {', '.join(sorted(unknown))}")

    missing = count_uncached(args.xlsx, workbook)
    result = {}
    for ws in workbook.worksheets:
        try:
            result[ws.title], note = convert_sheet(ws, overrides.get(ws.title, overrides.get(None)))
        except ValueError as error:
            parser.exit(1, f"Fehler: {error}\n")
        print(f"{ws.title}: {note}", file=sys.stderr)
        if ws.title in missing:
            print(f"{ws.title}: WARNUNG, {missing[ws.title]} Formeln ohne gespeichertes Ergebnis "
                  "(null im JSON); Datei in Excel öffnen und speichern", file=sys.stderr)

    text = json.dumps(result, ensure_ascii=False, indent=2) + "\n"
    if args.json:
        with open(args.json, "w", encoding="utf-8", newline="\n") as f:
            f.write(text)
    else:
        sys.stdout.write(text)


if __name__ == "__main__":
    main()
