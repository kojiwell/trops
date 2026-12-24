" Records the files that are saved inside Vim, also those that were not named
" on the command line. Add a line to ~/.vimrc to use it:
"
"   source /path/to/re-trops/integrations/vim/trops.vim
"
" It does nothing where trops is not on, and it never stops Vim from saving.

if exists('g:loaded_trops') || &compatible
    finish
endif
let g:loaded_trops = 1

function! s:Record(option) abort
    if empty($TROPS_SESSION) || !executable('trops')
        return
    endif
    let l:message = ''
    try
        let l:file = shellescape(expand('<afile>:p'))
        let l:message = system('trops record-file ' . a:option . ' -- ' . l:file)
        let l:failed = v:shell_error
    catch
        let l:failed = 1
        let l:message = v:exception
    endtry
    " Once is enough. A problem before saving comes again after it.
    if l:failed && empty(a:option) && !exists('s:warned')
        let s:warned = 1
        let l:text = 'trops did not record this file: ' . get(split(l:message, "\n"), 0, '')
        " A longer line would ask for a key.
        echomsg strpart(l:text, 0, &columns - 15)
    endif
endfunction

augroup trops
    autocmd!
    autocmd BufWritePre * call s:Record('--before')
    autocmd BufWritePost * call s:Record('')
augroup END
