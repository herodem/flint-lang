// Flint for VS Code: runs `flint check --json -` and shows the errors in the editor;
// `flint def` / `flint refs` answer Go to Definition, hover and Find All References,
// `flint rename` answers Rename Symbol (F2),
// `flint complete` lists the names for code completion, `flint fmt -` answers Format Document.
'use strict';

const vscode = require('vscode');
const cp = require('child_process');
const fs = require('fs');
const path = require('path');

const EXE = process.platform === 'win32' ? 'flint.exe' : 'flint';

let diagnostics;
let output;
const timers = new Map();   // uri -> pending timeout
const running = new Map();  // uri -> child process
let warnedMissing = false;
let warnedOld = false;

function config() {
    return vscode.workspace.getConfiguration('flint');
}

/** Finds the compiler: setting, then target/{release,debug} in the open folders, then PATH. */
function compilerPath(document) {
    const configured = config().get('path', '').trim();
    if (configured) {
        return configured;
    }
    const roots = [];
    const folder = document && vscode.workspace.getWorkspaceFolder(document.uri);
    if (folder) {
        roots.push(folder.uri.fsPath);
    }
    for (const f of vscode.workspace.workspaceFolders || []) {
        if (!roots.includes(f.uri.fsPath)) {
            roots.push(f.uri.fsPath);
        }
    }
    for (const root of roots) {
        for (const profile of ['release', 'debug']) {
            const candidate = path.join(root, 'target', profile, EXE);
            if (fs.existsSync(candidate)) {
                return candidate;
            }
        }
    }
    return 'flint';
}

function toRange(r) {
    return new vscode.Range(r.start.line, r.start.col, r.end.line, r.end.col);
}

function toDiagnostic(document, item) {
    let range = toRange(item.range);
    if (range.isEmpty) {
        // Make zero-width errors (e.g. "unexpected end of file") visible.
        const line = document.lineAt(Math.min(range.start.line, document.lineCount - 1));
        range = range.start.character < line.range.end.character
            ? new vscode.Range(range.start, range.start.translate(0, 1))
            : line.range;
    }
    let message = item.message;
    if (item.label && item.label !== item.message) {
        message += `\n${item.label}`;
    }
    if (item.help) {
        message += `\nhelp: ${item.help}`;
    }
    const d = new vscode.Diagnostic(range, message,
        item.severity === 'warning' ? vscode.DiagnosticSeverity.Warning : vscode.DiagnosticSeverity.Error);
    d.source = 'flint';
    if (Array.isArray(item.notes) && item.notes.length) {
        d.relatedInformation = item.notes.map(n =>
            new vscode.DiagnosticRelatedInformation(
                new vscode.Location(document.uri, toRange(n.range)), n.message));
    }
    return d;
}

function check(document) {
    if (document.languageId !== 'flint' || !config().get('check.enabled', true)) {
        return;
    }
    const key = document.uri.toString();
    const previous = running.get(key);
    if (previous) {
        previous.kill();
    }
    const version = document.version;
    const exe = compilerPath(document);
    const cwd = document.uri.scheme === 'file' ? path.dirname(document.uri.fsPath) : undefined;

    let child;
    try {
        // `--path` tells the compiler where the file is, so its `use` declarations
        // (other files of the project, `std`) can be found.
        const args = document.uri.scheme === 'file'
            ? ['check', '--json', '--path', document.uri.fsPath, '-']
            : ['check', '--json', '-'];
        if (config().get('noHeap')) {
            args.splice(1, 0, '--no-heap');
        }
        child = cp.spawn(exe, args, { cwd, windowsHide: true });
    } catch (e) {
        reportSpawnError(exe, e);
        return;
    }
    running.set(key, child);

    let stdout = '';
    let stderr = '';
    let failed = false;
    child.stdout.on('data', chunk => { stdout += chunk; });
    child.stderr.on('data', chunk => { stderr += chunk; });
    child.on('error', e => {
        failed = true;
        running.delete(key);
        reportSpawnError(exe, e);
    });
    child.on('close', (code, signal) => {
        if (running.get(key) === child) {
            running.delete(key);
        }
        if (failed || signal || document.isClosed || document.version !== version) {
            return; // superseded by a newer check
        }
        let items;
        try {
            items = JSON.parse(stdout.trim() || 'null');
        } catch (_) {
            items = null;
        }
        if (!Array.isArray(items)) {
            output.appendLine(`[check] ${exe} exited with ${code}`);
            if (stderr) {
                output.appendLine(stderr);
            }
            if (!warnedOld) {
                warnedOld = true;
                vscode.window.showWarningMessage(
                    'Flint: the compiler did not return JSON. Is it a version with `flint check --json`? See the "Flint" output for details.');
            }
            return;
        }
        diagnostics.set(document.uri, items.map(item => toDiagnostic(document, item)));
    });
    child.stdin.on('error', () => { /* the process ended early; handled in 'close' */ });
    child.stdin.end(document.getText());
}

function reportSpawnError(exe, e) {
    output.appendLine(`[check] cannot start ${exe}: ${e.message}`);
    if (warnedMissing) {
        return;
    }
    warnedMissing = true;
    vscode.window.showWarningMessage(
        `Flint: cannot start the compiler (${exe}). Build it with \`cargo build --release\` or set "flint.path".`,
        'Open Settings'
    ).then(choice => {
        if (choice === 'Open Settings') {
            vscode.commands.executeCommand('workbench.action.openSettings', 'flint.path');
        }
    });
}

function schedule(document) {
    const key = document.uri.toString();
    clearTimeout(timers.get(key));
    timers.set(key, setTimeout(() => {
        timers.delete(key);
        check(document);
    }, config().get('check.delay', 400)));
}

function quote(arg) {
    return /[\s"&'()]/.test(arg) ? `"${arg.replace(/"/g, '\\"')}"` : arg;
}

async function runFile(interp) {
    const editor = vscode.window.activeTextEditor;
    if (!editor || editor.document.languageId !== 'flint') {
        vscode.window.showInformationMessage('Flint: open a .fl file first.');
        return;
    }
    const document = editor.document;
    if (document.isUntitled) {
        vscode.window.showInformationMessage('Flint: save the file first.');
        return;
    }
    if (document.isDirty) {
        await document.save();
    }
    const exe = compilerPath(document);
    let terminal = vscode.window.terminals.find(t => t.name === 'Flint');
    if (!terminal) {
        terminal = vscode.window.createTerminal('Flint');
    }
    terminal.show(true);
    const prefix = process.platform === 'win32' && /^"|\s/.test(quote(exe)) ? '& ' : '';
    let flags = config().get('noHeap') ? ' --no-heap' : '';
    if (interp === true || config().get('run.interpreter')) {
        flags += ' --interp';
    } else if (config().get('run.release')) {
        flags += ' --release';
    }
    terminal.sendText(`${prefix}${quote(exe)} run${flags} ${quote(document.uri.fsPath)}`);
}

/**
 * Asks the compiler about the name at `position`: `flint def` (where it is
 * declared, with hover text), `flint refs` (all its uses) or `flint complete`
 * (the names that can be written there). The unsaved text
 * of the document is sent on stdin. Resolves to the parsed JSON, or `null`.
 * `more`: arguments of the command, and the texts that come before the document.
 */
function query(command, document, position, token, more = { args: [], text: '' }) {
    return new Promise(resolve => {
        if (document.uri.scheme !== 'file') {
            resolve(null);
            return;
        }
        const exe = compilerPath(document);
        const args = [command, '--path', document.uri.fsPath,
            '--line', String(position.line), '--col', String(position.character), ...more.args, '-'];
        if (config().get('noHeap')) {
            args.splice(1, 0, '--no-heap');
        }
        let child;
        try {
            child = cp.spawn(exe, args, { cwd: path.dirname(document.uri.fsPath), windowsHide: true });
        } catch (e) {
            reportSpawnError(exe, e);
            resolve(null);
            return;
        }
        let stdout = '';
        let stderr = '';
        child.stdout.on('data', chunk => { stdout += chunk; });
        child.stderr.on('data', chunk => { stderr += chunk; });
        child.on('error', e => {
            reportSpawnError(exe, e);
            resolve(null);
        });
        child.on('close', code => {
            try {
                resolve(JSON.parse(stdout.trim() || 'null'));
            } catch (_) {
                output.appendLine(`[${command}] ${exe} exited with ${code}`);
                if (stderr) {
                    output.appendLine(stderr);
                }
                resolve(null);
            }
        });
        if (token) {
            token.onCancellationRequested(() => child.kill());
        }
        child.stdin.on('error', () => { /* handled in 'close' */ });
        child.stdin.end(more.text + document.getText());
    });
}

function toLocation(loc) {
    return new vscode.Location(vscode.Uri.file(loc.file), toRange(loc.range));
}

const definitionProvider = {
    async provideDefinition(document, position, token) {
        const answer = await query('def', document, position, token);
        return answer && answer.location ? toLocation(answer.location) : null;
    }
};

const hoverProvider = {
    async provideHover(document, position, token) {
        if (!config().get('hover.enabled', true)) {
            return null;
        }
        const word = document.getWordRangeAtPosition(position);
        if (!word) {
            return null;
        }
        const answer = await query('def', document, position, token);
        if (!answer || !answer.hover) {
            return null;
        }
        return new vscode.Hover(new vscode.MarkdownString(answer.hover), word);
    }
};

const referenceProvider = {
    async provideReferences(document, position, context, token) {
        const answer = await query('refs', document, position, token);
        if (!Array.isArray(answer)) {
            return [];
        }
        let locations = answer.map(toLocation);
        if (context && !context.includeDeclaration) {
            const def = await query('def', document, position, token);
            if (def && def.location) {
                const d = toLocation(def.location);
                locations = locations.filter(l => !(l.uri.fsPath === d.uri.fsPath && l.range.isEqual(d.range)));
            }
        }
        return locations;
    }
};

/**
 * Asks `flint rename` about the name at `position`, with a new name or without one.
 * Other files with changes that are not saved go along, because the compiler reads the
 * rest of the project from the disk. The answer is an error when the name must stay.
 */
async function askRename(document, position, token, to) {
    const args = to === undefined ? [] : [`--to=${to}`];
    let text = '';
    for (const other of vscode.workspace.textDocuments) {
        if (other !== document && other.isDirty && other.languageId === 'flint' && other.uri.scheme === 'file') {
            const t = other.getText();
            args.push(`--unsaved=${Buffer.byteLength(t, 'utf8')}:${other.uri.fsPath}`);
            text += t;
        }
    }
    const answer = await query('rename', document, position, token, { args, text });
    if (!answer) {
        throw new Error('the compiler gave no answer. Is it a version with `flint rename`? See the "Flint" output for details.');
    }
    if (answer.error) {
        throw new Error(answer.error);
    }
    return answer;
}

const renameProvider = {
    async prepareRename(document, position, token) {
        const answer = await askRename(document, position, token);
        return { range: toRange(answer.range), placeholder: answer.name };
    },
    async provideRenameEdits(document, position, newName, token) {
        const answer = await askRename(document, position, token, newName);
        const edit = new vscode.WorkspaceEdit();
        for (const e of answer.edits) {
            // The compiler does not know what this one refers to: VS Code shows a preview.
            const ask = e.sure ? undefined : {
                needsConfirmation: true,
                label: 'May be the same name',
                description: 'in code that the compiler cannot follow'
            };
            edit.replace(vscode.Uri.file(e.file), toRange(e.range), e.text, ask);
        }
        return edit;
    }
};

const KINDS = {
    field: 'Field', method: 'Method', function: 'Function', variant: 'EnumMember',
    constant: 'Constant', struct: 'Struct', enum: 'Enum', trait: 'Interface',
    type: 'Class', module: 'Module', keyword: 'Keyword', variable: 'Variable', parameter: 'Variable'
};

/** Whether what `insert` adds after the name is already written after the cursor. */
function alreadyWritten(insert, rest) {
    if (insert.includes('=>')) {
        return /^\s*(=>|\(|\{|\|)/.test(rest);
    }
    if (insert.endsWith('= $0')) {
        return /^\s*=/.test(rest);
    }
    return insert.includes('(') ? /^\s*\(/.test(rest) : /^\s*\{/.test(rest);
}

function toCompletion(item, rest) {
    // A name that the file does not have yet comes with the `use` that brings it.
    const label = item.use ? { label: item.name, description: `use ${item.use.path}` } : item.name;
    const c = new vscode.CompletionItem(label, vscode.CompletionItemKind[KINDS[item.kind] || 'Text']);
    if (item.use) {
        c.additionalTextEdits = [new vscode.TextEdit(toRange(item.use.range), item.use.text)];
    }
    c.sortText = `${item.group}${item.name}`;
    if (item.detail) {
        c.detail = item.detail;
    }
    if (item.doc) {
        c.documentation = new vscode.MarkdownString(item.doc);
    }
    if (item.insert && !alreadyWritten(item.insert, rest)) {
        c.insertText = new vscode.SnippetString(item.insert);
    }
    return c;
}

const completionProvider = {
    async provideCompletionItems(document, position, token, context) {
        if (!config().get('completion.enabled', true)) {
            return null;
        }
        const line = document.lineAt(position.line).text;
        const before = line.slice(0, position.character);
        const typed = context && context.triggerCharacter;
        // One `:` is not a path yet, and `..` is a range.
        if (typed === ':' && !before.endsWith('::') || typed === '.' && before.endsWith('..')) {
            return null;
        }
        const answer = await query('complete', document, position, token);
        if (!Array.isArray(answer) || token && token.isCancellationRequested) {
            return null;
        }
        const rest = line.slice(position.character).replace(/^\w+/, '');
        return answer.map(item => toCompletion(item, rest));
    }
};

/** Format Document (and `editor.formatOnSave`): `flint fmt -` with the unsaved text on stdin. */
const formattingProvider = {
    provideDocumentFormattingEdits(document, options, token) {
        return new Promise(resolve => {
            const exe = compilerPath(document);
            const file = document.uri.scheme === 'file' ? document.uri.fsPath : null;
            const args = file ? ['fmt', '--path', file, '-'] : ['fmt', '-'];
            const text = document.getText();
            let child;
            try {
                child = cp.spawn(exe, args, { cwd: file ? path.dirname(file) : undefined, windowsHide: true });
            } catch (e) {
                reportSpawnError(exe, e);
                resolve([]);
                return;
            }
            const stdout = [];
            let stderr = '';
            child.stdout.on('data', chunk => { stdout.push(chunk); });
            child.stderr.on('data', chunk => { stderr += chunk; });
            child.on('error', e => {
                reportSpawnError(exe, e);
                resolve([]);
            });
            child.on('close', code => {
                // A file with mistakes stays as it is; they are in the Problems panel.
                if (code !== 0) {
                    if (stderr) {
                        output.appendLine(`[fmt] ${stderr.replace(/\x1b\[[0-9;]*m/g, '')}`);
                    }
                    resolve([]);
                    return;
                }
                const formatted = Buffer.concat(stdout).toString('utf8');
                const all = new vscode.Range(document.positionAt(0), document.positionAt(text.length));
                resolve(formatted === text ? [] : [vscode.TextEdit.replace(all, formatted)]);
            });
            if (token) {
                token.onCancellationRequested(() => child.kill());
            }
            child.stdin.on('error', () => { /* handled in 'close' */ });
            child.stdin.end(text);
        });
    }
};

function activate(context) {
    diagnostics = vscode.languages.createDiagnosticCollection('flint');
    output = vscode.window.createOutputChannel('Flint');
    context.subscriptions.push(diagnostics, output);

    const selector = { language: 'flint', scheme: 'file' };
    context.subscriptions.push(
        vscode.languages.registerDefinitionProvider(selector, definitionProvider),
        vscode.languages.registerHoverProvider(selector, hoverProvider),
        vscode.languages.registerReferenceProvider(selector, referenceProvider),
        vscode.languages.registerRenameProvider(selector, renameProvider),
        vscode.languages.registerCompletionItemProvider(selector, completionProvider, '.', ':'),
        vscode.languages.registerDocumentFormattingEditProvider({ language: 'flint' }, formattingProvider),
        vscode.commands.registerCommand('flint.run', () => runFile(false)),
        vscode.commands.registerCommand('flint.runInterp', () => runFile(true)),
        vscode.commands.registerCommand('flint.check', () => {
            const editor = vscode.window.activeTextEditor;
            if (editor) {
                warnedMissing = false;
                warnedOld = false;
                check(editor.document);
            }
        }),
        vscode.workspace.onDidOpenTextDocument(check),
        vscode.workspace.onDidSaveTextDocument(check),
        vscode.workspace.onDidChangeTextDocument(e => {
            if (e.document.languageId === 'flint' && config().get('check.onType', true)) {
                schedule(e.document);
            }
        }),
        vscode.workspace.onDidCloseTextDocument(document => {
            const key = document.uri.toString();
            clearTimeout(timers.get(key));
            timers.delete(key);
            diagnostics.delete(document.uri);
        }),
        vscode.workspace.onDidChangeConfiguration(e => {
            if (e.affectsConfiguration('flint')) {
                warnedMissing = false;
                if (!config().get('check.enabled', true)) {
                    diagnostics.clear();
                }
                vscode.workspace.textDocuments.forEach(check);
            }
        })
    );

    vscode.workspace.textDocuments.forEach(check);
}

function deactivate() {
    for (const child of running.values()) {
        child.kill();
    }
    for (const t of timers.values()) {
        clearTimeout(t);
    }
}

module.exports = { activate, deactivate };
