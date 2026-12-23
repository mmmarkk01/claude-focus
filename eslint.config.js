import js from '@eslint/js';

export default [
    {ignores: ['target/']},
    js.configs.recommended,
    {
        files: ['extension/*.js'],
        languageOptions: {
            // What GNOME's JavaScript engine provides and the extension uses.
            globals: {
                console: 'readonly',
                global: 'readonly',
                TextDecoder: 'readonly',
            },
        },
    },
];
