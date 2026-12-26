import js from '@eslint/js';

export default [
    {ignores: ['target/', '**/.claude/']},
    js.configs.recommended,
    {
        files: ['extension/*.js'],
        languageOptions: {
            // What GNOME's JavaScript engine provides and the extension uses.
            globals: {
                console: 'readonly',
                TextDecoder: 'readonly',
            },
        },
    },
    {
        // `global` exists only inside GNOME Shell. prefs.js, cli.js and
        // cliOutput.js also load in the settings window, which doesn't have it.
        files: ['extension/extension.js', 'extension/highlight.js', 'extension/waitingMenu.js'],
        languageOptions: {globals: {global: 'readonly'}},
    },
    {
        // Runs inside KWin; its first comment tells where these come from.
        files: ['src/kwin.js'],
        languageOptions: {
            globals: {
                workspace: 'readonly',
                callDBus: 'readonly',
                caller: 'readonly',
                wanted: 'readonly',
            },
        },
    },
];
