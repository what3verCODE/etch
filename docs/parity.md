# Функциональный паритет с Penpot

Цель Etch — воспроизвести весь набор возможностей Penpot. Ориентир для первых сравнений — установленная версия 2.18.7. [Руководство Penpot](https://help.penpot.app/user-guide/) обновляется отдельно. При расхождении записываем версию, настройки и наблюдаемое поведение обоих продуктов.

Ниже — карта проверок. Перед реализацией каждой области сверяем доступные в эталоне команды, их ограничения и сочетания клавиш. Успех одного примера не закрывает всю область.

| Область | Пример приёмочного сценария |
| --- | --- |
| Рабочее пространство | Пользователь Penpot открывает проект, находит страницы, слои и свойства на привычных местах. Проверяем расположение панелей, фокус, сочетания клавиш и контекстные меню. |
| Холст и слои | На вложенных досках выделить несколько слоёв, переместить с привязкой, изменить порядок, скрыть и заблокировать. Проверить выделение после отмены и повтора. |
| Вектор и оформление | Отредактировать узлы кривой, выполнить булеву операцию, добавить маску, градиент, обводки, тень и размытие. Сравнить холст и экспорт. |
| Текст и изображения | Набрать кириллицу с разными начертаниями, изменить ширину блока, обрезать изображение. Проверить переносы и предупреждение об отсутствующем шрифте. |
| Адаптивная вёрстка | Вложить Flex в Grid, задать отступы, ограничения размеров и перенос строк. Сравнить положение детей на трёх ширинах родителя. |
| Компоненты и варианты | Поменять текст во вложенном экземпляре, переключить вариант и обновить оригинал. Проверить сохранность локального текста и сброс переопределения. |
| Библиотеки и токены | Подключить библиотеку из другого документа, применить типографику и цвет через ссылку на токен, сменить тему и принять обновление библиотеки. |
| Прототипирование | Создать два стартовых потока, переход с анимацией и перекрывающий экран. Проверить прокрутку, закрытие и возврат в режиме просмотра. |
| Передача в разработку | Открыть макет с правом просмотра, измерить расстояния, скопировать свойства, CSS и SVG. Проверить ограничения доступа к инспектору. |
| Импорт и экспорт | Перенести проект по [сценарию миграции](migration.md). Проверить экспорт нескольких объектов в SVG, PNG, JPEG, WEBP и PDF с заданными размерами. |
| Проекты и команды | Пригласить участника, поменять роль, перенести документ между проектами, отозвать ссылку и проверить доступ из второй сессии. |
| Совместная работа | Двое меняют соседние слои. После переподключения оба видят обе правки. Отмена своей правки сохраняет чужую. |
| Комментарии и история | Привязать обсуждение к месту на доске, ответить, закрыть ветку, сохранить версию и восстановить её на тестовом документе. |
| Плагины и интеграции | Установить расширение, дать доступ на чтение, проверить отказ при записи. Проверить доставку события через вебхук. Совместимость с существующими плагинами проверять отдельно. |
| MCP | [Агент](mcp.md) находит доску, создаёт экземпляр, меняет подпись и получает изображение результата. Человек видит изменение и отменяет его. Проверить запрет записи для наблюдателя. |
| Развёртывание | Запустить свою установку без сервисов Penpot, создать команду, сделать резервную копию и восстановить документы с медиа и правами на чистой установке. |

## Реестр сценариев

[Задание для Codex, статусы и критерии приёмки](parity-mission.md). Первые три строки относятся к исторической [контрольной доске 640×480](#контрольная-доска-640480) в Penpot 2.18.7. [Функциональный перечень по 12 областям](functionality.md) составляет отдельную часть этого реестра. Там для каждого действия указано, доступно ли оно пользователю. Ниже записаны результаты отдельных сравнений с эталоном и технических проверок. Расхождение в пикселях не отменяет наличия команды, а наличие команды не подтверждает совпадение результата. При повторном сравнении сохраняй версию эталона и ссылку на результат.

| ID | Приоритет | Статус | Сценарий и критерий | Результат Etch |
| --- | --- | --- | --- | --- |
| PAINT-001 | P1 | `VERIFIED` | Экспортировать прямоугольник с внутренней чёрной линией 5 при 1×. Все каналы должны совпасть с Penpot SVG | [Penpot](comparison/penpot-solid.png) и [Etch](comparison/etch-solid.png) совпали по всем 307 200 пикселям |
| PAINT-002 | P1 | `DIFFERENT` | Сравнить вертикальный градиент внутренней линии 5 при 1× с Penpot SVG. Проверить совпадение RGBA | [Penpot](comparison/penpot-gradient.png) и [Etch](comparison/etch-gradient.png) различаются на 1103 пикселях, максимум 1 |
| PAINT-003 | P1 | `DIFFERENT` | Проверить внешний край внутренней линии со сторонами 5, 12, 16, 3. Сравнить покрытие подложки при 1× с Penpot WebAssembly | [Penpot](comparison/penpot-sides.png) и [Etch](comparison/etch-sides.png) различаются на 2487 пикселях, максимум 79 |

Для этих записей использованы [настройки обводки Penpot](https://github.com/penpot/penpot/blob/2.18.7/frontend/src/app/main/ui/workspace/sidebar/options/menus/stroke.cljs), [рендерер WebAssembly](https://github.com/penpot/penpot/blob/2.18.7/render-wasm/src/render/fills.rs#L185-L193), [импорт Etch](../crates/exchange/src/penpot/strokes.rs) и [экспорт с тестами](../crates/exchange/src/render/strokes.rs). Условия сравнения и различия рендереров приведены ниже.

### Импорт и токены в Penpot 2.19.6

Проверка 1 января 2027 года. Основной эталон — [стабильный релиз 2.19.6](https://github.com/penpot/penpot/releases/tag/2.19.6), [коммит a566dbc](https://github.com/penpot/penpot/commit/a566dbce65784216ae87ab70515f002ed04bbe0d). Настройки, исходные данные и контрольные суммы записаны в [отчёте][proof-v3]. Границы проверки задаёт действие в строке. Тесты Etch расположены в конце указанных модулей. Для повреждённых входных данных поведение Penpot в окне пока неизвестно.

| ID | Приоритет | Статус | Действие и критерий | Результат и доказательства |
| --- | --- | --- | --- | --- |
| FILE-001 | P0 | `IMPLEMENTED` | В архиве два одноимённых независимых документа. Однозначно [выбрать источник][v3] до записи | [CLI][cli] выдаёт список ID и отказывается от неявной записи. [Окно][selection] даёт выбор. Тест [unrelated_files_require_a_choice_even_when_their_names_match][package]. Нужна парная проверка пакетного импорта |
| FILE-002 | P0 | `IMPLEMENTED` | Продублировать запись слоя в [архиве][import-v3]. Исключить подмену содержимого при выборе | [Чтение ZIP][media] прекращается до разбора манифеста. Проверен CLI и тест [duplicate_zip_entries_are_rejected_before_selecting_a_document][package] |
| FILE-003 | P0 | `IMPLEMENTED` | В [библиотеке][v3] заменить ID или имя в метаданных. Исключить смешивание двух источников | Отказ до записи. Тест [each_imported_library_must_match_its_manifest_entry][package] |
| FILE-004 | P0 | `VERIFIED` | Открыть B с [отложенной связью][links-v3] без доступного поставщика. Сохранить ширину 133, цвет, имена привязок и сведения о зависимости из исходного архива | [Два снимка совпали][pending-proof]. [Тесты импорта][external] и [модели][pending] проверяют переносимую копию, метаданные видны также в [MCP][mcp-tools]. Описание сохранено в Etch даже при пустом ответе `resolution` в Penpot |
| FILE-018 | P0 | `PARTIAL` | При [двух совпадениях][links-v3] исключить автоматическую подмену, выбрать нужный источник | [Сравнение][pending-proof]. [Окно][selection] и [CLI][cli] позволяют указать подходящий экспорт. [Тесты][external] проверяют отказ при двух совпадениях. Нет списка сетевых кандидатов |
| FILE-019 | P0 | `VERIFIED` | Подключить [библиотеку A][links-v3] из отдельного файла с прежним ID. Исходная тема потребителя и его два токена должны сохраниться | [Две страницы, ширина 170 и совпадение обоих PNG][pending-proof]. [Сборка архива и тесты][external], [подтверждение в окне][stroke-tests] |
| FILE-020 | P0 | `DIFFERENT` | Подключить [поставщика B][links-v3] по ID или единственному совпадению slug, сравнить назначение источника и активные наборы | [Размер и цвет совпадают][pending-proof]. Penpot выключает наборы потребителя. [Импорт Etch][external] сохраняет Normal из исходного статуса. [Проверка через MCP][mcp-tests] |
| FILE-021 | P0 | `IMPLEMENTED` | Перенести две картинки с одинаковым именем [объекта хранилища][v3] из разных архивов и сохранить бюджет размера всей поставки | [Чтение ресурсов][media] различает архивы. [Тесты][external] проверяют разные пиксели и предел 512 МиБ. Сравнение с Penpot для коллизии ещё не проводилось |
| FILE-005 | P0 | `IMPLEMENTED` | У двух [медиа][v3] один ID. Не перезаписать пиксели документа ресурсом из библиотеки | Идентичные данные разделяют один ресурс, разные блокируют запись. Тест [a_library_can_share_an_image_but_cannot_replace_the_consumers_pixels][package] |
| COMP-001 | P0 | `IMPLEMENTED` | Убрать слой [оригинала][v3] без экземпляров. Найти потерянный компонент до записи | [Отчёт][component-import] указывает страницу и слой. Тест [unreferenced_component_metadata_cannot_silently_disappear][package] |
| FILE-006 | P0 | `VERIFIED` | Загрузить [template.penpot][v1-template] через [импорт v1][v1-reader]. Открыть единственное изображение 512×512 и сохранить JPEG без перекодирования. PNG при 1× совпадает с обеими версиями рендерера | [Сравнение][v1-proof], [чтение медиа и тест legacy_media_resolves_by_storage_id_and_rejects_replaced_bytes][v1-etch]. Байты JPEG и все пиксели совпали |
| FILE-007 | P0 | `VERIFIED` | Открыть [chained-components-changes-propagation][v1-cases]. Сохранить дерево из 21 слоя, шесть оригиналов и шесть экземпляров. Сравнить шесть верхних досок при 1× | [Оба пути экспорта и оба рендерера][v1-proof] дали одни и те же доски и связи. [Импорт и тесты][v1-etch], [связи][v1-components] |
| FILE-008 | P0 | `DIFFERENT` | Загрузить [duplicated-pages][v1-cases]. Сохранить все 19 слоёв, разрешить совпадение ID копии и оригинала, проверить ссылки и свопы | [Три новых ID][v1-proof]. [Сохранены связи и локальные значения, сброс отличается от Penpot][dup-3]. [Тест component_copy_preserves_its_source_and_local_board_references][v1-recovery] |
| FILE-009 | P0 | `DIFFERENT` | Открыть [remove-swap-slots][v1-cases]. Сохранить контент отсутствующего в дереве листа без изменения видимого результата | [Все пять досок совпали][v1-proof]. [Лист сохранён скрытым с предупреждением][dup-slot]. В Penpot он недоступен из дерева. [Тест a_leaf_with_a_missing_parent_survives_hidden_but_corrupt_sibling_lists_fail][v1-recovery] |
| FILE-010 | P0 | `PARTIAL` | Открыть связанный [swas-as-override][v1-cases]. Сохранить 2 034 слоя двух файлов, кривые, вложенные SVG, связи и три потока | [Результаты][v1-proof]. [Перенесены все 14 действий][draft-proof]. Восстановлены [заливки 673 фигур][svg-v1]. CSS сохранён инертным. [Импорт][v1-catalog], [тесты SVG и одиночных узлов][v1-recovery] |
| FILE-011 | P0 | `IMPLEMENTED` | Обрезать [экспорт v1][v1-reader], подменить секцию, UUID или байты вложения. Исключить частичную запись | [Тесты секций и контрольных сумм][v1-etch], [проверки Fressian][v1-decoder]. Сравнение диагностики Penpot предстоит |
| FILE-012 | P1 | `DIFFERENT` | Сопоставить 47 видимых досок и изображений из [девяти файлов][v1-reader] с прямым экспортом PNG при 1× через [export_shape][pen-shape] | [47/47 между путями импорта, 25/47 с SVG и 23/47 с WebAssembly][v1-proof]. [Рендер и тесты][region] |
| FILE-013 | P0 | `IMPLEMENTED` | Выделить [одиночные узлы пути][v1-cases]. Переместить их без появления прямоугольника, переоткрыть и отменить | [Геометрия и тесты](../crates/core/src/vector.rs), [тест isolated_path_anchor_can_be_moved_reopened_and_undone][v1-recovery]. [Оба импорта проверены через два клиента][v1-proof]. Прямая правка узла в Penpot ещё не сверена |
| FILE-014 | P0 | `VERIFIED` | Повторить [наследование краски][pen-svg-inherit] от группы, отмену через `none` и приоритеты атрибутов в 66 непрозрачных и унаследованных примерах. Сравнить значения RGBA в заданных точках WebAssembly | [Сетка и контрольная сумма][svg-v1]. [Импорт и тесты][svg-ink], [вложенность][v1-recovery]. Проверенный набор не включает столбец 5 |
| FILE-015 | P1 | `DIFFERENT` | Сверить все пиксели сетки из 72 фигур с [WebAssembly][pen-svg-derived] и [SVG][pen-svg-props] | [В WebAssembly 6 528 различий на единицу, в SVG 17 408 с максимумом 200][svg-v1]. [Тесты красок][svg-ink] |
| FILE-016 | P0 | `DIFFERENT` | Открыть восемь значков библиотеки FILE-010. Сверить [форму][pen-svg-inherit], цвет и прозрачность в PNG 24×24 | [Устранено исчезновение 673 заливок][svg-v1]. [Импорт][svg-ink], [проверки вложенности][v1-recovery]. Изображения v1 и v3 совпали внутри Etch. Остались отличия сглаживания и CSS |
| FILE-017 | P0 | `VERIFIED` | В [одном экспорте][v3] у потребителя и библиотеки одинаковые ID страницы, доски и прямоугольника. После открытия оба макета доступны отдельно | [Две страницы, четыре слоя и три пары имён][src-proof]. [Тесты ссылок и коллизий][scopes]. При проверке двух досок каждый слой сохранил свои привязки |
| PROTO-001 | P0 | `VERIFIED` | [Создать переходы без цели][pen-draft]. Назначить доску таймеру после импорта, отменить и повторить с сохранением задержки и флага прокрутки | [Две копии, четыре действия, последовательность целей и два PNG][draft-proof] в [SDK][pen-draft-api] и Etch. [Импорт и тесты][prototype-import], [тесты MCP][mcp-tests] |
| PROTO-002 | P1 | `IMPLEMENTED` | В [панели прототипа][pen-draft-panel] задать таймер или оверлей без цели. Соединить с доской маркером и снять цель без потери настроек | [Панель][proto-controls] и [тесты окна][stroke-tests]. [Сохранение проверено][draft-proof]. Сравнение жестов назначения и снятия в Penpot предстоит |
| TOK-001 | P0 | `VERIFIED` | Экспортировать [вторую тему][status] с привязкой ширины и пустым выбором в старых метаданных. Сохранить тему, привязку и вид при 1× | [Импорт и тест][parse] сохраняют Compact, ширину 96 и привязку. [Разница RGBA][proof-v3] снизилась с 6 290 пикселей до нуля |
| TOK-002 | P0 | `VERIFIED` | В Penpot [снять последний флажок набора][themes] и экспортировать. Сохранить локальную ширину и привязку при нуле активных токенов | [Ядро][binding] сохраняет 96, одна привязка. [Тесты][active-tests] и [нулевая разница RGBA][proof-v3]. Проверен импорт состояния |
| TOK-003 | P0 | `VERIFIED` | Перенести [общий источник][import-v3] с разными темами у поставщика и потребителя, проверить цвета и ширину в двух файлах | [Вариант B][src-proof] даёт 133 и 73 в SVG, WebAssembly и Etch. [Тесты импорта][linked] проверяют также независимый выбор, когда у файлов разные наборы |
| TOK-004 | P0 | `VERIFIED` | Включить два [набора вручную][pen-sets-order] в обоих порядках. Последним применяется набор, который ниже в библиотеке | [На двух страницах][dup-tokens] оба порядка дали 96 и `#FFB689`. [Переключение][token-choice] и [тест импорта][parse] используют порядок библиотеки |
| TOK-005 | P0 | `IMPLEMENTED` | Передать несовпадающие [тему и наборы][status]. Предупредить пользователя и сохранить доступные наборы | [Тесты импорта][parse] проверяют рассогласование, неизвестный набор и повреждённое состояние. Отсутствие записи поддерживается для старых экспортов |

[svg-v1]: comparison/binfile-2.19.6.md#заливки-вложенных-svg
[svg-ink]: ../crates/exchange/src/penpot/svg.rs
[pen-svg-props]: https://github.com/penpot/penpot/blob/2.19.6/frontend/src/app/main/ui/shapes/attrs.cljs#L212-L268
[pen-svg-derived]: https://github.com/penpot/penpot/blob/2.19.6/common/src/app/common/render_wasm/svg_derived.cljs#L332-L384
[pen-svg-inherit]: https://github.com/penpot/penpot/blob/2.19.6/render-wasm/src/shapes.rs#L1834-L1859
[draft-proof]: comparison/prototype-2.19.6.md
[pen-draft-panel]: https://github.com/penpot/penpot/blob/2.19.6/frontend/src/app/main/ui/workspace/sidebar/options/menus/interactions.cljs#L428-L456
[proto-controls]: ../crates/desktop/src/player/controls.rs
[pen-draft]: https://github.com/penpot/penpot/blob/2.19.6/common/src/app/common/types/shape/interactions.cljc#L205-L215
[pen-draft-api]: https://github.com/penpot/penpot/blob/2.19.6/frontend/src/app/plugins/shape.cljs#L83-L200
[prototype-import]: ../crates/exchange/src/penpot/prototype.rs
[v3]: https://github.com/penpot/penpot/blob/2.19.6/backend/src/app/binfile/v3.clj#L290-L470
[import-v3]: https://github.com/penpot/penpot/blob/2.19.6/backend/src/app/binfile/v3.clj#L884-L903
[links-v3]: https://github.com/penpot/penpot/blob/2.19.6/backend/src/app/binfile/v3.clj#L1100-L1185
[groups-proof]: comparison/token-groups-2.19.6.md#выбор-групп
[group-alias]: comparison/token-groups-2.19.6.md#ссылки-между-группами
[group-paint]: comparison/token-groups-2.19.6.md#сохранённая-заливка
[group-model]: ../crates/core/src/tokens/groups.rs
[group-compose]: ../crates/exchange/src/penpot/tokens/compose.rs
[pen-propagate]: https://github.com/penpot/penpot/blob/2.19.6/frontend/src/app/main/data/workspace/tokens/propagation.cljs#L235-L270
[themes]: https://github.com/penpot/penpot/blob/2.19.6/common/src/app/common/files/tokens.cljc#L618-L709
[status]: https://github.com/penpot/penpot/blob/2.19.6/common/src/app/common/files/tokens.cljc#L815-L859
[package]: ../crates/exchange/src/penpot.rs
[parse]: ../crates/exchange/src/penpot/tokens.rs
[linked]: ../crates/exchange/src/penpot/tokens/linked.rs
[pen-src]: https://github.com/penpot/penpot/blob/2.19.6/frontend/src/app/plugins/library.cljs#L1310-L1338
[src-proof]: comparison/token-sources-2.19.6.md
[src-book]: ../crates/core/src/tokens/sources.rs
[src-picker]: ../crates/desktop/src/panels/tokens.rs
[scopes]: ../crates/exchange/src/penpot/scopes.rs
[external]: ../crates/exchange/src/penpot/external.rs
[pending]: ../crates/core/src/library/external.rs
[pending-proof]: comparison/token-sources-2.19.6.md#отложенные-библиотеки
[media]: ../crates/exchange/src/penpot/archive.rs
[component-import]: ../crates/exchange/src/penpot/component.rs
[binding]: ../crates/core/src/tokens.rs
[active-tests]: ../crates/core/src/tokens/change.rs
[cli]: ../src/files.rs
[selection]: ../crates/desktop/src/files/choice.rs
[proof-v3]: migration.md#экспорт-из-penpot-2196

### Оформление и обмен с Penpot 2.19.6

Для следующих строк [пошаговое сравнение][outline-proof] проведено 1 января 2027 года на том же коммите. Стороны перечислены по часовой стрелке от верхней. В тестах импорта и сравнения цвета сравниваются все четыре канала. Строки с точным совпадением не распространяются на другие масштабы и рендереры.

| ID | Приоритет | Статус | Действие в Penpot и критерий | Результат и доказательства Etch |
| --- | --- | --- | --- | --- |
| TOK-006 | P0 | `VERIFIED` | [Привязать][stroke-menu] line справа в Normal. При переносе сохранить 5, 3, 16, 3, один ключ и RGBA 1× | [Импорт и тесты][parse], [состояние 1][outline-proof] совпало |
| TOK-007 | P0 | `VERIFIED` | [Назначить][stroke-menu] other снизу, переключить на Compact. Требуются 5, 3, 8, 3 и 5, 13, 9, 3 с двумя ключами | [Смена темы после переноса][parse], [состояния 2 и 3][outline-proof]. Оба PNG 1× совпали |
| TOK-008 | P0 | `VERIFIED` | [Применить][stroke-menu] line ко всем сторонам и заменить только правую на other. Сохранить четыре привязки при совпадении и различии толщин | [Импорт][parse], [состояния 4 и 5][outline-proof]. Ключи и PNG 1× совпали |
| TOK-009 | P0 | `VERIFIED` | Выбрать [подключённый справочник][pen-src], сменить тему и вернуть локальный выбор из обоих начальных состояний | [В 38 сравнениях][src-proof] нет отличий PNG. [Снимки и тесты][src-book], [переключатель][src-picker], [GUI][stroke-tests] и [агент][mcp-tests]. Независимое редактирование сетевой библиотеки сюда не входит |
| TOK-010 | P0 | `VERIFIED` | [Включить вторую группу][themes] при одной активной теме. Не сбрасывать первый набор | [Обе группы][groups-proof] активны, ширина 96, исходный цвет сохранён. [Импорт и тест][parse], [окно][stroke-tests] |
| TOK-014 | P0 | `VERIFIED` | Открыть палитру с [16 вариантами в восьми группах][themes]. Выбрать Day, Option51 и Compact, сменить Day на Night и снять Option51. Сохранить все 16 исходных тем без предупреждений | [Сравнение][groups-proof] и [тест всех восьми групп][parse]. Включённые наборы совпали, общий набор применён один раз. До изменения требовалось принять потери |
| TOK-015 | P0 | `VERIFIED` | Открыть документ с [ручным выбором][status] двух наборов при четырёх именованных темах. Включить Compact. Сохранить число тем и цвет | [Импорт][parse] сохранил четыре темы вместо пяти, имя активной темы при открытии пустое. [Сравнение][groups-proof] и [тесты MCP][mcp-tests] |
| TOK-016 | P1 | `VERIFIED` | С двумя [группами][themes] снять выбор только в Density, затем выключить Night. Оставить обе привязки и последнее оформление | [Модель и тесты][group-model], [GUI][src-picker], [MCP][mcp-tools]. [Проверены][groups-proof] ширина 170, цвет #224499, отмена и повтор |
| TOK-017 | P0 | `VERIFIED` | При [отключённом источнике][pen-propagate] сохранить ссылку Day → ink, включить и снять Compact, вернуть Normal | [Четыре старта][group-alias]. Библиотека сохранена. Отключение оставляет 96 и #C3117A, включение даёт 170 и #DEFA70. [Проверка типов][binding], [регрессия][parse] |
| TOK-018 | P0 | `VERIFIED` | При [сохранённой заливке][pen-propagate] выключить и включить Night, отдельно переключить соседнюю группу. Применить токен и вернуть исходный вид отменой | [Сравнение][group-paint]. При включении #224499, при отмене #DEFA70. [Состояние и тесты][token-choice] |
| TOK-019 | P0 | `VERIFIED` | [Вернуть источник][pen-src] с прежней темой после переключения на свой. Сверить обновлённый цвет потребителя при неизменной теме поставщика | [Старт #11B240 и повторный выбор #224499][group-paint]. На странице поставщика Etch осталась сохранённая заливка. [Тесты][linked] |
| TOK-020 | P0 | `PARTIAL` | В одном архиве объединить файл с [ручным выбором][status] и файл с [активной темой][themes]. Не создавать лишних тем и не менять выбор второго файла | При смешанном выборе в [общем каталоге][group-compose] возможна служебная тема «Активные наборы». [Тест ungrouped_local_themes_match_the_consumers_short_name_only][linked]. Сопоставление этого случая в окне предстоит |
| TOK-011 | P1 | `IMPLEMENTED` | [Отвязать одну сторону][stroke-menu] у экземпляра. При ручном вводе сохранить цвет, значения других сторон и их привязки после отмены | [Тесты GUI][stroke-tests], [модель экземпляра][component-core], [проверка через MCP][mcp-tests]. Полная последовательность в Penpot пока не проверена |
| PAINT-004 | P0 | `VERIFIED` | Импортировать из v3 [сплошную внутреннюю линию][stroke-v3] 5, 12, 16, 3 без старого флага. Требуется точное совпадение WASM при 1× | [Тесты импорта][stroke-import]. [Сравнение][outline-proof] дало 0 отличающихся пикселей вместо 2 336 |
| PAINT-005 | P1 | `VERIFIED` | Повторить PAINT-001 в [SVG][stroke-menu] на новом релизе при 1×. Сохранить точное совпадение | [Экспорт][stroke-export] дал [0 отличий][outline-proof] |
| PAINT-006 | P1 | `DIFFERENT` | Повторить PAINT-002 с [градиентом][stroke-menu] при 1×. Проверить RGBA | [Экспорт][stroke-export] дал [1 106 отличий][outline-proof], максимум 1 |
| PAINT-007 | P1 | `DIFFERENT` | Повторить PAINT-003. Сопоставить [подложку WASM][wasm-fill] при 1× и 1,3× | [Тесты растра][stroke-export] и [холста][stroke-mesh]. При 1× [устранены 334 отличия выше 2][outline-proof], при 1,3× максимум 31 у доски в начале координат |
| PAINT-008 | P1 | `DIFFERENT` | Нанести [штрихи 7 / 4][wasm-runs] по четырём сторонам. Край каждого участка заканчивается штрихом. Сравнить RGBA 1× | [Контуры][runs] и [SVG][svg-tests] сохраняют интервалы. [Один пиксель отличается на 12][outline-proof] |
| PAINT-009 | P1 | `DIFFERENT` | Применить [автоматический шаг][wasm-runs] и смешанный пунктир. Сравнить внутренний край и просветы при 1× | [Тесты геометрии][stroke-core], [52 и 134 отличия][outline-proof] с максимумом 1 |
| PAINT-010 | P1 | `DIFFERENT` | Нанести [точки][wasm-runs] внутри и по центру. Сравнить отсечение на границе фигуры | [Тесты геометрии][stroke-core]. [Отличия на дугах][outline-proof] достигают 67 и 96 |
| PAINT-011 | P1 | `DIFFERENT` | Повторить [пунктир][wasm-runs] на скруглённых углах, снаружи и на двух ненулевых сторонах. Сравнить RGBA | [Тесты выделения и геометрии][stroke-core]. [Максимум 95, 1 и 12 соответственно][outline-proof] |
| PAINT-012 | P1 | `VERIFIED` | Вывести [256 сочетаний цвета и непрозрачности][pen-opacity] при 1× на белой и чёрной досках. Требуется совпадение RGBA с обоими рендерерами | [Сравнение][feedback-proof]. Оба PNG совпали полностью. [Растеризация и тест raster_opacity_uses_byte_alpha_without_rounding_the_stored_or_vector_value][region], [проверка цветов в окне][canvas-ink] |
| PAINT-013 | P1 | `VERIFIED` | Повторить PAINT-012 на фоне `#202848` в [WebAssembly][wasm-opacity] | [0 отличий после округления вместо 17 280][feedback-proof]. [Общий расчёт][raster-alpha], [экспорт и тесты][region] |
| PAINT-014 | P1 | `DIFFERENT` | Повторить PAINT-013 с [SVG][pen-opacity] | [Сравнение][feedback-proof] даёт 41 600 отличий на единицу. [Рендер и тесты][region] |
| PAINT-015 | P1 | `DIFFERENT` | Отключить фон, сохранить [альфу и RGB][pen-opacity] в PNG при 1× | [Сравнение][feedback-proof]. Максимум снизился с 85 до 1. В WebAssembly осталось 2 240 несовпадающих пикселей, в SVG 3 200. [Рендер и тесты][region] |
| PAINT-016 | P1 | `VERIFIED` | Сопоставить [полупрозрачную доску][wasm-opacity] с обводками и группу с двумя наложенными потомками за границей контейнера при 1× в WebAssembly | [Сравнение][feedback-proof]. Оба PNG совпали, соседний слой непрозрачен. [Тест stacked_strokes_keep_overflow_opacity_outside_boards_and_groups][stroke-export] |

[outline-proof]: comparison/strokes-2.19.6.md
[stroke-v3]: https://github.com/penpot/penpot/blob/2.19.6/common/src/app/common/files/migrations.cljc#L2144
[stroke-menu]: https://github.com/penpot/penpot/blob/2.19.6/frontend/src/app/main/ui/workspace/sidebar/options/menus/stroke.cljs#L78-L200
[wasm-fill]: https://github.com/penpot/penpot/blob/2.19.6/render-wasm/src/render/fills.rs#L218-L241
[wasm-runs]: https://github.com/penpot/penpot/blob/2.19.6/render-wasm/src/render/strokes.rs#L436-L544
[stroke-import]: ../crates/exchange/src/penpot/strokes.rs
[stroke-core]: ../crates/core/src/stroke/sides.rs
[component-core]: ../crates/core/src/component.rs
[runs]: ../crates/core/src/stroke/sides/pattern.rs
[stroke-export]: ../crates/exchange/src/render/strokes.rs
[stroke-mesh]: ../crates/desktop/src/vectors.rs
[svg-tests]: ../crates/exchange/src/svg.rs
[stroke-tests]: ../crates/desktop/src/worker.rs
[mcp-tests]: ../tests/mcp.rs

### Контрольная миграция, быстродействие и история

Контрольный экспорт Penpot 2.18.7, команды сравниваются с 2.19.6 на том же коммите. Архив и привязанные к нему данные остаются локальными. Аппаратные нормативы и проверки формата журнала относятся к Etch. Для них нет измерения Penpot на этой машине. В этих строках `IMPLEMENTED` означает, что выполнен указанный критерий Etch. Полный сравнительный статус остаётся открытым. Результаты и условия повторения приведены в [замерах][route-report].

| ID | Приоритет | Статус | Действие и критерий | Результат и доказательства Etch |
| --- | --- | --- | --- | --- |
| PERF-001 | P0 | `IMPLEMENTED` | [Открыть][pen-pages] доску по ссылке. Первое обновление до 1 500 мс с запуском службы и 1 000 мс с работающей службой | [Два режима][open-measure], по пять повторов. Максимумы 1 363,12 и 889,45 мс |
| PERF-002 | P0 | `IMPLEMENTED` | [Масштабировать][pen-zoom] и перемещать камеру с панелями и без них, отдельно под нагрузкой MCP. Интервал p95 и p99 ниже 16,7 мс | [Маршрут][measure], максимальная медиана p99 за четыре серии 8,96 мс, редкие интервалы до 16,90 мс после прогрева |
| PERF-003 | P0 | `IMPLEMENTED` | [Передвинуть][pen-move] и [отменить][pen-undo] через MCP. Ответ p95 ниже 50 мс, обновление окна p95 ниже 100 мс после ответа | [Вторая серия из 222 ревизий][background]. Получены 36,61 и 78 мс. Максимум ответа 61,70 мс. Изменение физического пикселя не измерено |
| PERF-004 | P0 | `PARTIAL` | [Сохранить версию][pen-history] и продолжать работать, пока пишется снимок. Уложить запись и длинный хвост в бюджет обычной правки | [Фоновая запись][checkpoints]. У семи правок со снимком медиана 32,27 мс вместо 422,90 мс. При непрерывной записи остаётся синхронный путь. [Запоздалый результат и повторный запуск][server] |
| PERF-005 | P0 | `PARTIAL` | [Выбрать слой][pen-select] при подгонке страницы из 42 372 слоёв. Обеспечить интерактивный выбор и точное отсечение геометрии | [Щелчок][measure] подтверждается за 62,82 мс при прогретой службе после [отсечения][clip] и [повторной отрисовки](measurements.md#повторная-отрисовка-неподвижной-страницы) вместо исходных 325,82 мс. Дополнительно 20 МиБ пикового RSS. [Проверка выделения, сдвига и смены ревизии](../crates/desktop/src/worker.rs) |
| PERF-006 | P1 | `IMPLEMENTED` | [Сменить страницу][pen-pages] при открытом дереве, снять прошлое выделение и показать новую сцену | [Тестовые клики][measure]. [Медиана][background] 13,23 мс вместо 27,60 мс при прогретой службе |
| PERF-007 | P0 | `IMPLEMENTED` | Снова [открыть][pen-pages] крупный документ после остановки с 30 событиями после последнего снимка или 19 смешанными изменениями. Уложиться в 1,5 с с запуском службы | [Пять повторов на каждую серию](measurements.md#открытие-окна-с-незаписанным-снимком). Максимумы 1 458,35 и 1 435,87 мс. [Проверка зависимостей и тесты](../crates/core/src/document/validation.rs), [распределение эффектов](../crates/desktop/src/effects.rs) |
| MCP-001 | P1 | `IMPLEMENTED` | [Прикрепить обсуждение][pen-comments], передвинуть доску, повторить запрос, отменить и ответить. Требуются одна правка на ключ, привязанная метка и исходный PNG после отмены | [Сквозные тесты][mcp-tests], [111 циклов][route-report]. Сохранены обе реплики, проверен перезапуск. [У плагина][feedback-proof] не подтверждён эквивалент ключа повтора. Сравнение положения и истории выделено в MCP-008 и MCP-009 |
| MCP-002 | P1 | `VERIFIED` | В одном [блоке отмены][pen-undo-block] установить 256 прямоугольникам непрозрачность 83%. Одним действием отменить, повторить, отменить. Сверить значения и PNG при 1× | [Все 256 значений и PNG в обоих рендерерах][feedback-proof] совпали с точностью модели f32. [Операции][mcp-tools], [тест one_cross_client_undo_recovers_all_swatches_after_an_atomic_opacity_change][mcp-tests] |
| MCP-003 | P1 | `VERIFIED` | [Получить PNG][pen-shape] прямоугольника и доски с этим потомком из PAINT-001 при 1×. Пиксели совпадают с обоими рендерерами и CLI | [Режим shape][agent-image], [тест изоляции][mcp-tests], [сравнение][mcp-export]. На контрольном проекте устранены 320 отличающихся пикселей при выборе слоя. Снимок холста сохранён |
| MCP-004 | P1 | `VERIFIED` | [Получить SVG][pen-shape] тех же объектов. Вернуть текст, согласовать размеры и RGBA после отображения в Chrome | [PNG из SVG совпали][mcp-export] для обоих размеров и рендереров. [Реализация][agent-image], [тесты][mcp-tests] |
| MCP-005 | P1 | `VERIFIED` | Задать [заливку PNG][pen-fill] 170×85 в рамке 85×85. Получить исходные байты, отвергнуть SVG и доску без фото | [Сравнение][mcp-export], [режим fill][agent-image], [регрессия обрезки][mcp-tests]. Все байты совпали |
| MCP-006 | P1 | `DIFFERENT` | [Выгрузить рамку][pen-shape] с PNG из MCP-005 в режиме shape и сравнить все пиксели с WebAssembly | [Растеризация][region], [сравнение][mcp-export]. До замены фильтра отличались 324 пикселя из 7 225, максимум 10. После замены совпадение с SVG-экспортёром, отличие от WebAssembly 150 пикселей на единицу |
| MCP-007 | P1 | `DIFFERENT` | [Выгрузить всю страницу][pen-shape] с доской из MCP-003. Получить содержимое страницы | [В Penpot][mcp-export] WebAssembly возвращает 1×1, SVG завершился с тайм-аутом. [Etch][region] использует границы видимых объектов, [тесты][mcp-tests] |
| MCP-008 | P1 | `VERIFIED` | Через [плагин][pen-plugin-discussion] в WebAssembly создать ветку, сдвинуть доску, ответить, отменить, повторить, отменить и переоткрыть. Сверить метку, две реплики и PNG | [Оба редактора][feedback-proof] дали X метки 312 → 320 → 312 → 320 → 312, PNG совпали. [Привязка][thread-anchor], [сквозные тесты][mcp-tests] |
| MCP-009 | P1 | `DIFFERENT` | Повторить MCP-008 c [SVG][pen-plugin-discussion] | [У плагина X остался 312, у Etch стал 320][feedback-proof]. Ответ и PNG сохранились. [Привязка][thread-anchor], [тест перемещения][mcp-tests] |
| MCP-010 | P1 | `VERIFIED` | Два автора создают по ветке. Применить [onlyYours][pen-plugin-discussion], ответить на чужое сообщение, отобрать открытые ветки | [Результаты обоих рендереров][feedback-proof] совпали с [mine][mcp-comments] до и после ответа. [Тест comment_participation_includes_replies_and_filters_before_pagination][mcp-tests], [интерфейс][gui-comments] |
| MCP-011 | P1 | `IMPLEMENTED` | Создать две учётные записи с одним именем, сменить роль первой, отозвать доступ и проверить выдачу [по участнику][pen-plugin-discussion] в том же процессе | [Два профиля на отдельном хосте Etch][feedback-proof]. [Тест смены роли и отзыва](../tests/team.rs), [авторство][thread-anchor]. Отзыв на действующем плагине ещё не проверен |
| DATA-001 | P0 | `IMPLEMENTED` | [Восстановить версию][pen-history] и отменить её. Сохранить возможность отмены после переноса архива в пустую базу | [Проверка воспроизведения журнала][history], [тест version_restore_across_checkpoints_retires_new_ids_and_survives_restart][server]. Вторая база сохранила историю и результат отмены |
| DATA-002 | P0 | `IMPLEMENTED` | Повредить раннее событие перед более новым [снимком][pen-history]. Прервать резервное копирование до публикации файла | [Регрессия damaged_history_before_the_last_checkpoint_cannot_be_sealed_as_a_valid_backup][server]. Ранее такой архив принимался, теперь [проверяются все события][history] |
| DATA-003 | P0 | `IMPLEMENTED` | Обрезать конец сжатого сообщения или [снимка][pen-history], склеить два потока. Требуется отказ даже при полностью читаемом JSON | [Тесты распаковки][wire] и [записи][store] отвергают повреждение. Прежние несжатые записи читаются |
| DATA-004 | P0 | `IMPLEMENTED` | Подменить автора в индексе повторов. Исключить получение чужого подтверждения по ключу | [Тест a_mismatched_retry_index_never_acknowledges_someone_elses_edit][server]. Отклоняются чтение, повтор и проверка статуса. В [MCP Penpot][pen-mcp] аналогичный контракт не установлен |
| DATA-005 | P0 | `IMPLEMENTED` | Прервать процесс после подтверждения, до [снимка][pen-history]. Повтор ключа не должен сдвинуть ревизию, отмена возвращает исходный вид | [Проверены PostgreSQL и действующий клиент MCP](measurements.md#прерывание-до-записи-снимка). [Восстановление и проверки доступа](../crates/server/src/local/recovery.rs), [тест повторов](../tests/team.rs). У Penpot нет подтверждённого эквивалента этого протокола |
| DATA-006 | P0 | `IMPLEMENTED` | При [восстановлении][pen-history] и догрузке правок пропустить первое, промежуточное или последнее событие, подменить автора. Прервать чтение при повреждении | [Один запрос на диапазон][history] сверяет последовательность и подтверждения. [Тест replay_and_incremental_reads_require_the_complete_requested_journal_range][server], [проверка архива с 496 событиями](measurements.md#открытие-окна-с-незаписанным-снимком). Проверка порчи журнала относится к формату Etch |

[pen-plugin-discussion]: https://github.com/penpot/penpot/blob/2.19.6/frontend/src/app/plugins/page.cljs#L416-L496
[pen-opacity]: https://github.com/penpot/penpot/blob/2.19.6/frontend/src/app/plugins/shape.cljs#L629-L646
[pen-undo-block]: https://github.com/penpot/penpot/blob/2.19.6/frontend/src/app/plugins/history.cljs#L23-L44
[wasm-opacity]: https://github.com/penpot/penpot/blob/2.19.6/render-wasm/src/render.rs#L3010-L3040
[feedback-proof]: comparison/mcp-workflow-2.19.6.md
[raster-alpha]: ../crates/core/src/scene.rs
[thread-anchor]: ../crates/core/src/protocol.rs
[mcp-comments]: ../src/mcp/tools/comments.rs
[gui-comments]: ../crates/desktop/src/discussion/list.rs
[canvas-ink]: ../crates/desktop/src/viewport/paint.rs
[pen-pages]: https://github.com/penpot/penpot/blob/2.19.6/frontend/src/app/main/data/workspace/pages.cljs
[pen-zoom]: https://github.com/penpot/penpot/blob/2.19.6/frontend/src/app/main/data/workspace/zoom.cljs
[pen-move]: https://github.com/penpot/penpot/blob/2.19.6/frontend/src/app/main/data/workspace/transforms.cljs
[pen-undo]: https://github.com/penpot/penpot/blob/2.19.6/frontend/src/app/main/data/workspace/undo.cljs
[pen-select]: https://github.com/penpot/penpot/blob/2.19.6/frontend/src/app/main/data/workspace/selection.cljs
[pen-comments]: https://github.com/penpot/penpot/blob/2.19.6/frontend/src/app/main/data/workspace/comments.cljs
[pen-mcp]: https://github.com/penpot/penpot/blob/2.19.6/mcp/packages/server/src/tools/ExecuteCodeTool.ts
[pen-shape]: https://github.com/penpot/penpot/blob/2.19.6/mcp/packages/server/src/tools/ExportShapeTool.ts
[v1-template]: https://github.com/penpot/penpot/blob/2.19.6/backend/test/backend_tests/test_files/template.penpot
[v1-cases]: https://github.com/penpot/penpot/tree/2.19.6/common/test/cases
[v1-reader]: https://github.com/penpot/penpot/blob/2.19.6/backend/src/app/binfile/v1.clj#L462-L645
[v1-proof]: comparison/binfile-2.19.6.md
[v1-etch]: ../crates/exchange/src/penpot/legacy.rs
[v1-catalog]: ../crates/exchange/src/penpot/legacy/package.rs
[v1-decoder]: ../crates/exchange/src/penpot/legacy/fressian.rs
[v1-recovery]: ../crates/exchange/src/penpot/recovery.rs
[v1-components]: ../crates/exchange/src/penpot/component.rs
[pen-history]: https://github.com/penpot/penpot/blob/2.19.6/backend/src/app/features/file_snapshots.clj
[pen-fill]: https://github.com/penpot/penpot/blob/2.19.6/mcp/packages/plugin/src/PenpotUtils.ts#L421-L462
[mcp-export]: comparison/mcp-export-2.19.6.md
[agent-image]: ../src/mcp/tools/image.rs
[background]: measurements.md#фоновые-снимки-и-выбор-слоя
[checkpoints]: ../crates/server/src/storage/checkpoint.rs
[route-report]: measurements.md#повторный-маршрут-после-изменений-импорта
[open-measure]: ../tooling/measure_open.py
[measure]: ../crates/desktop/src/measure.rs
[clip]: ../crates/desktop/src/viewport/composite.rs
[mcp-tools]: ../src/mcp/tools.rs
[region]: ../crates/exchange/src/render.rs
[store]: ../crates/server/src/storage.rs
[history]: ../crates/server/src/storage/history.rs
[wire]: ../crates/core/src/transport.rs
[server]: ../crates/server/src/lib.rs

### Компоненты и дублирование в Penpot 2.19.6

1 января 2027, [эталон a566dbc и протокол сравнения][dup-proof]. На реальных файлах выполнены команды из SDK Penpot и через два клиента MCP Etch. Действия с клавиатуры в Etch повторены в тестовом окне egui. Для каждой строки показана проверенная часть сценария.

| ID | Приоритет | Статус | Действие и критерий | Результат и доказательства |
| --- | --- | --- | --- | --- |
| COMP-002 | P1 | `VERIFIED` | В [трёхстраничном файле][dup-pages] изменить цвет исходного эллипса. Сверить распространение значения, отмену и повтор в WebAssembly | [Наследование][component-core] совпало на трёх страницах в обоих форматах. [Ход проверки][dup-3] |
| COMP-003 | P1 | `VERIFIED` | На первой странице [заменить экземпляр][pen-slot], изменить оригинал, задать локальный цвет, сбросить и четыре раза отменить. Проверить данные | [Оба рендерера и оба импорта][dup-3] дали одинаковую последовательность цветов. [Замены и возврат][component-core] |
| COMP-004 | P0 | `DIFFERENT` | На второй странице [сбросить вложенную правку][pen-slot] и отдельно замену. Сверить состав дерева, цвет и отмену | После каждого сброса Penpot теряет четыре слоя, [Etch сохраняет их][dup-3]. [Тест вложенного сброса][v1-components] |
| COMP-005 | P1 | `DIFFERENT` | Сравнить шесть состояний COMP-003 с [PNG][pen-shape] обеих реализаций Penpot | [304–330 пикселей расхождения][dup-3] на доске 186×172. [Растеризация Etch][region] |
| COMP-006 | P1 | `VERIFIED` | [Перенести][pen-relocate] отдельный синий экземпляр в корень и на другую доску. Сверить родителей, координаты, цвет, изображения и отмену | [Оба варианта][dup-slot] совпали. [Правка и история][dup-edit] |
| COMP-007 | P1 | `VERIFIED` | [Перенести зелёный экземпляр][pen-relocate], сбросить замену внутри и отменить | Цвет внутри поменялся с синего на красный и обратно. [Две доски и координаты][dup-slot] совпали. [Привязки][component-core] |
| COMP-008 | P1 | `VERIFIED` | [Продублировать зелёный экземпляр][pen-relocate] с шагом 102. Сбросить только правую замену и отменить обе правки | [Порядок, цвета и PNG совпали][dup-slot]. [Тест copied_instances_keep_their_nested_swaps_and_reset_separately][component-core] |
| CANVAS-001 | P1 | `VERIFIED` | [Дублировать доску][pen-duplicate] 640×480. Проверить зазор 50, [локальную направляющую и поток][pen-dup-guides], отмену и повтор, равенство изображений | [Координаты, Flow 1 и SHA-256][dup-board] совпали. [Общая операция и тесты][dup-op], [ввод][stroke-tests] |
| CANVAS-002 | P1 | `VERIFIED` | [Дублировать прямоугольник][pen-duplicate] без сдвига, передвинуть на (11, 9), снова дублировать за десять секунд. Сверить все координаты | [Одинаковый шаг][dup-board]. [Обработка команды][dup-gui], [тест повторного ввода][stroke-tests] |
| CANVAS-003 | P1 | `VERIFIED` | [Скопировать две доски вместе][pen-dup-order], проверить порядок и переходы между копиями, независимость оригиналов, отмену и повтор | [Обе копии][dup-pair] совпали по пикселям и назначению переходов. [Тесты MCP][mcp-tests] отдельно проверяют права, повтор запроса и конфликт |
| TOK-012 | P0 | `VERIFIED` | [Сделать копии][pen-dup-order] прямоугольника и [страницы][pen-page-duplicate] с токенами ширины и цвета. Отключить последний набор, вернуть темы и сверить значения | [Обе привязки и значения сохранены][dup-tokens], 12 из 12 сравнений PNG доски без отличий. [Исходные значения][dup-op], [выбор наборов][token-choice], [тест окна][stroke-tests] |
| TOK-013 | P1 | `IMPLEMENTED` | Вручную отключить набор, [переименовать][pen-tok-toggle] токен и набор, затем включить его заново. Сохранить последний цвет до включения | [Правки и тесты][active-tests] сохраняют последнее значение до возврата набора. Отдельное сравнение с Penpot предстоит |

[dup-pages]: https://github.com/penpot/penpot/blob/2.19.6/common/test/common_tests/logic/duplicated_pages_test.cljc
[pen-slot]: https://github.com/penpot/penpot/blob/2.19.6/frontend/src/app/plugins/shape.cljs#L1542-L1640
[pen-relocate]: https://github.com/penpot/penpot/blob/2.19.6/common/test/common_tests/logic/comp_remove_swap_slots_test.cljc
[pen-duplicate]: https://github.com/penpot/penpot/blob/2.19.6/frontend/src/app/main/data/workspace/selection.cljs#L430-L489
[pen-dup-guides]: https://github.com/penpot/penpot/blob/2.19.6/common/src/app/common/logic/libraries.cljc#L3006-L3058
[pen-dup-order]: https://github.com/penpot/penpot/blob/2.19.6/common/src/app/common/logic/libraries.cljc#L3330-L3427
[dup-proof]: comparison/duplicates-2.19.6.md
[dup-3]: comparison/duplicates-2.19.6.md#три-страницы
[dup-slot]: comparison/duplicates-2.19.6.md#перемещение-и-замена
[dup-board]: comparison/duplicates-2.19.6.md#дублирование-на-холсте
[dup-op]: ../crates/core/src/edit/duplicate.rs
[dup-edit]: ../crates/core/src/edit.rs
[dup-gui]: ../crates/desktop/src/clipboard.rs
[dup-transfer]: ../crates/core/src/transfer.rs

[pen-sets-order]: https://github.com/penpot/penpot/blob/2.19.6/common/src/app/common/files/tokens.cljc#L756-L768
[pen-page-duplicate]: https://github.com/penpot/penpot/blob/2.19.6/frontend/src/app/main/data/workspace/pages.cljs#L188-L213
[pen-tok-toggle]: https://github.com/penpot/penpot/blob/2.19.6/frontend/src/app/main/data/workspace/tokens/library_edit.cljs
[dup-pair]: comparison/duplicates-2.19.6.md#две-доски-с-переходом
[dup-tokens]: comparison/duplicates-2.19.6.md#копии-с-токенами
[token-choice]: ../crates/core/src/tokens/activation.rs

### Ежедневная работа в Penpot 2.19.6 и Etch

[Проверки сохранности данных, компонентов и библиотек от 2 января](comparison/editor-2.19.6.md) дополняют [функциональный реестр](functionality.md). Для новых сценариев использованы исходники Penpot и тесты Etch. Для статуса `VERIFIED` остаётся парное сравнение в двух продуктах.

Эталон [2.19.6, a566dbc](https://github.com/penpot/penpot/commit/a566dbce65784216ae87ab70515f002ed04bbe0d). Здесь записаны результаты отдельных шагов. В [перечне возможностей](functionality.md) приведены остальные шаги, условия и ограничения для каждой области. В связанных отчётах есть настройки, ссылки на исходники обеих программ и названия тестов.

| ID | Приоритет | Статус | Действие и критерий | Результат |
| --- | --- | --- | --- | --- |
| CARD-001 | P1 | `VERIFIED` | В копии поменять имя, цвет и текст, обновить оригинал и дважды пройти историю. Сверить строки и свойства трёх карточек | [Имена, цвета, подписи и положение совпали](comparison/card-workflow-2.19.6.md#обновить-основной-компонент-из-копии). Соседняя копия сохранила подпись |
| CARD-002 | P0 | `DIFFERENT` | Изменить подпись, заменить вложенную кнопку и передать изменение в оригинал. Проверить локальный текст у двух копий | [Размеры и места совпали](comparison/card-workflow-2.19.6.md#заменить-вложенную-кнопку). Etch сохранил обе совместимые подписи, Penpot их потерял |
| CARD-003 | P0 | `VERIFIED` | Импортировать результат обновления вложенной кнопки и ещё одной замены. Сбросить замену и отменить сброс | [Три файла](comparison/card-workflow-2.19.6.md#импортировать-уже-выполненную-замену) открылись без замечаний. Устаревший ID указывает на место кнопки в исходной карточке |
| CARD-004 | P0 | `VERIFIED` | Сузить рамку фотографии с Cmd на 24 px, затем расширить на 40 px, включить сохранение пропорций. Проверить размеры, кадр и исходные пиксели | [Все три состояния](comparison/card-workflow-2.19.6.md#кадрировать-фотографию-и-сменить-файл) пережили импорт и повторное открытие |
| CARD-005 | P1 | `VERIFIED` | При вставке растра через MCP указать только ширину, только высоту, оба размера и ни одного. Сверить итоговую геометрию | [Четыре прямоугольника](comparison/card-workflow-2.19.6.md#изображение-и-svg-из-сообщения) совпали с точностью до 0,001 px |
| CARD-006 | P1 | `DIFFERENT` | Вставить тот же SVG 48×32 через API и найти вершины | [Положения вершин совпали](comparison/card-workflow-2.19.6.md#изображение-и-svg-из-сообщения). Etch использует прозрачную доску, Penpot создаёт группу с дополнительным прямоугольником |
| CARD-007 | P0 | `VERIFIED` | Открыть прямоугольник и аватар с двумя заливками, поменять порядок, передвинуть край на 24 px, проверить все исходники | [Все четыре PNG и положения окон сохранились](comparison/photo-fills-2.19.6.md#аватар-фон-под-снимком-и-тонировка) |
| CARD-008 | P0 | `VERIFIED` | Заменить четыре снимка оригинала при трёх переопределениях в копии. Проверить источники у двух копий | [Обновлены 9 из 12 снимков, три остались прежними](comparison/photo-fills-2.19.6.md#локальные-изменения-в-карточках) |
| CARD-009 | P1 | `VERIFIED` | Над кадрированным фото назначить второй снимок в 35% и сдвинуть левый край с Cmd на 12 px | [Ширина 60, в долях рамки положения −0,2 и −0,6, ширины 1,2 и 1,6](comparison/photo-fills-2.19.6.md#аватар-фон-под-снимком-и-тонировка) |
| CARD-010 | P1 | `VERIFIED` | Выбрать вложенную переименованную кнопку, открыть замену, переключить список и сетку, пройти две вложенные папки и вернуться | [Локальное имя и путь к оригиналу остаются видны](comparison/card-workflow-2.19.6.md#выбрать-замену-в-библиотеке). Доступны команды текущей копии |
| CARD-011 | P1 | `PARTIAL` | Открыть SVG доски с фотографиями на двух этапах редактирования | [В Etch заливки снова редактируются, Penpot принимает оба файла](comparison/photo-fills-2.19.6.md#передача-доски-с-фотографиями-через-svg). В Penpot появляются отдельные группы и меняется обрезка |
| TYPE-001 | P1 | `VERIFIED` | Через Enter или двойной щелчок заменить строку, завершить Esc. Проверить повторный Esc и отмену | [Замена, подтверждение и снятие выделения](comparison/text-editing-2.19.6.md#замена-существующей-подписи) |
| TYPE-002 | P1 | `VERIFIED` | Изменить только выравнивание среднего абзаца и подчеркнуть часть слова | [Остальные абзацы и границы выделения](comparison/text-editing-2.19.6.md#абзацы-и-заливка-выделения) сохранены |
| TYPE-003 | P1 | `VERIFIED` | Увеличить подпись с автоматическими размерами и ввести новую строку. Сверить обновление рамки и полей ширины и высоты до подтверждения | [Изменились только автоматические оси, размер при выходе сохранился](comparison/text-editing-2.19.6.md#text-122-text-123-text-124-размеры-во-время-набора) |
| TYPE-004 | P1 | `VERIFIED` | Ввести текст ниже нижней границы фиксированной рамки и щёлкнуть по последней строке | [Строка доступна до границы доски, рамка сохраняет размеры](comparison/text-editing-2.19.6.md#text-124-строки-за-границами-фиксированной-рамки) |
| TYPE-005 | P1 | `VERIFIED` | Выделить цену с насыщенностью 600, применить Cmd+B, увеличить кегль и вернуть его | [Насыщенность цифр 700, кегль 18 → 19 → 18](comparison/text-editing-2.19.6.md#text-102-text-106-сочетания-для-цены). В остальной подписи стиль сохранился |
| TYPE-006 | P1 | `VERIFIED` | Ввести «Цена 199» латинским курсивом без кириллических глифов | [Сохраняются цифры и исходная гарнитура](comparison/text-editing-2.19.6.md#text-135-в-выбранной-гарнитуре-нет-кириллицы). Кириллица берётся из доступного прямого начертания |
| TYPE-007 | P1 | `VERIFIED` | Ввести другую цену поверх всех выделенных цифр и отдельно поверх одной цифры. Разбить надпись на абзацы, вставить строки и удалить слово | [Наследование стиля и границы слов](comparison/text-editing-2.19.6.md#замена-цены-и-перенос-слов) совпали. Отмену незавершённого ввода и Insert проверяли отдельно, есть различия |
| FLOW-001 | P1 | `VERIFIED` | Сузить вложенную панель Flex до 216 и 140 px, проверить размещение соседей при переносе | [Три размера и координаты](comparison/responsive-layout-2.19.6.md#перенос-вложенной-панели) |
| FLOW-002 | P1 | `VERIFIED` | Перенести заголовок колонки Grid с Cmd и без него, дублировать одну строку | [Совпали позиции и число элементов](comparison/grid-editor-2.19.6.md). Пиксели границ сравниваются отдельно |
| FLOW-003 | P0 | `DIFFERENT` | Скопировать два целых ряда и вставить в конец. Сверить число карточек и уникальность ссылок | [Penpot повторяет ID, результат зависит от запуска](comparison/grid-editor-2.19.6.md#пограничные-случаи). В Etch каждая копия имеет отдельный ID |
| FLOW-004 | P1 | `DIFFERENT` | Схлопнуть колонку до 0 px. Проверить координаты содержимого | В Etch привязка к сетке сохраняется, в Penpot наблюдается [сдвиг](comparison/grid-editor-2.19.6.md#пограничные-случаи) |
| FLOW-005 | P1 | `VERIFIED` | У экземпляра задать поле 16 слева, у оригинала выровнять единственный заголовок по центру | [В обеих программах смещения 92 и 84 px](comparison/responsive-layout-2.19.6.md#одна-подпись-во-вложенной-кнопке) |
| FLOW-006 | P1 | `VERIFIED` | Снять Grid сочетанием Shift+A, повторным нажатием создать Flex и сузить родителя | [Fill сохранился, ширина двух детей уменьшилась со 180 до 132 px](comparison/responsive-layout-2.19.6.md#снятие-раскладки-и-повторное-включение-через-клавиатуру) |
| FLOW-007 | P0 | `VERIFIED` | Переключить родителя с двумя кнопками Fill на Hug, вернуть Fill слева и сузить родителя | [Сохраняются две ширины 116, после сужения 68 и 116](comparison/responsive-layout-2.19.6.md#переключение-fill-и-hug-в-экземпляре). В копии рабочего проекта кнопки больше не схлопываются |
| FLOW-008 | P1 | `VERIFIED` | Выделить две кнопки, включить Fill и задать общее правое поле. Перевести в Absolute и вернуть | [Ширины и отступы](comparison/responsive-layout-2.19.6.md#изменение-двух-кнопок-одним-действием) сохранены. На рабочей копии проверены три отмены. Отличие в растеризации подписей осталось |
| CANVAS-004 | P1 | `VERIFIED` | Перенести копию с Alt поверх другой карточки, отпустить указатель и отменить | [Оригинал и копия остаются на общей доске](comparison/designer-actions-2.19.6.md#дублирование-перетаскиванием) |
| CANVAS-005 | P1 | `VERIFIED` | Изменить порядок двух выбранных слоёв в обоих порядках выделения. Сверить порядок и отмену | [Проверены 16 вариантов](comparison/designer-actions-2.19.6.md#порядок-нескольких-выделенных-слоёв) |
| CANVAS-006 | P1 | `VERIFIED` | Вызвать Flatten для объединения, проверить узлы и отменить | [Путь повторяет контур, отмена возвращает оба операнда](comparison/designer-actions-2.19.6.md#контуры-значков) |
| CANVAS-007 | P1 | `VERIFIED` | Включить K и удвоить размер Flex с текстом и скруглениями | [Масштабируются размеры детей, радиус и текст. Вложенные блокировки сохраняются](comparison/designer-actions-2.19.6.md#пропорциональное-масштабирование-карточки) |
| CANVAS-008 | P1 | `DIFFERENT` | Проверить положение детей при увеличении Grid через K и изменении ширины доски | [В Etch итоговая раскладка видна сразу. В Penpot она применяется после изменения ширины](comparison/designer-actions-2.19.6.md#пропорциональное-масштабирование-карточки) |
| CANVAS-009 | P1 | `VERIFIED` | Нажать I, взять цвет пикселя по кнопке мыши, отпустить над другой точкой, отменить | [Взят пиксель в момент нажатия с учётом фона](comparison/designer-actions-2.19.6.md#выбор-цвета-с-фотографии). Escape до выбора сохраняет выделение |
| CANVAS-010 | P2 | `PARTIAL` | Скопировать доску как изображение и вставить в другое окно. Для той же доски получить CSS с потомками и без них | [Проверены](comparison/designer-actions-2.19.6.md#копирование-карточки) растр 2×, порядок, текст, SVG и оба режима CSS. Передача PNG во внешнее приложение через системный буфер не проверена |

### Визуальные различия

| ID | Приоритет | Статус | Критерий | Результат |
| --- | --- | --- | --- | --- |
| RASTER-001 | P1 | `DIFFERENT` | Сравнить кадрированную фотографию с Penpot WebAssembly на прозрачном фоне и доске 640×480 | [До 150 отличающихся пикселей, максимум 1 на канал](comparison/card-workflow-2.19.6.md#визуальные-различия). Полные исходники совпали |
| RASTER-002 | P1 | `DIFFERENT` | Сравнить PNG одной карточки при смене подписи и передаче свойств оригиналу | [Различается растеризация букв](comparison/card-workflow-2.19.6.md#визуальные-различия) |
| RASTER-003 | P1 | `DIFFERENT` | Сопоставить PNG вставленных через MCP фигур | [Геометрия совпала, отличаются края и выборки растров](comparison/card-workflow-2.19.6.md#визуальные-различия) |
| RASTER-004 | P1 | `DIFFERENT` | Сопоставить PNG доски 640 × 480 с тонировкой и фотографиями в эллипсах | [5 694–21 866 отличающихся пикселей у четырёх вариантов](comparison/photo-fills-2.19.6.md#визуальные-различия) |
| RASTER-005 | P1 | `DIFFERENT` | Сравнить поля у экспортированной подписи с фиксированным размером и выступающими строками | [Сохраняются все шесть строк. В Etch граница экспорта включает пустое поле рамки](comparison/text-editing-2.19.6.md#text-124-строки-за-границами-фиксированной-рамки) |
| RASTER-006 | P1 | `DIFFERENT` | Сопоставить PNG доски Etch с результатом после открытия SVG в Penpot | [24 220 пикселей до обрезки и 21 960 после](comparison/photo-fills-2.19.6.md#растр-после-обмена-svg). После возврата SVG в Etch отличий в обоих состояниях нет |

### Технические проверки на копии проекта

| ID | Приоритет | Статус | Критерий | Результат |
| --- | --- | --- | --- | --- |
| ROUTE-001 | P0 | `IMPLEMENTED` | Дизайнер меняет кадр и текст, ставит замечание. Агент по ссылке меняет одну карточку, дизайнер отменяет, повторяет, открывает заново и возвращает исходник | [Сквозной прогон](comparison/card-workflow-2.19.6.md#совместная-правка-с-вводом-в-окне) на PostgreSQL 19. Все четыре снимка и контексты восстановлены, .etch побайтово совпал. Управление вводом через egui |
| ROUTE-002 | P0 | `IMPLEMENTED` | Во время ответа изменить другую страницу, затем одновременно править одну и ту же подпись | [Сохранились фокус, черновик и камера](comparison/card-workflow-2.19.6.md#окно-редактора-и-черновик-ответа). Конфликт текста потребовал выбора версии |
| ROUTE-003 | P0 | `IMPLEMENTED` | В экземпляре кадрировать и переставить две заливки, через MCP заменить снимок в оригинале. Отменить, повторить и открыть заново | [Локальные снимки и кадры сохранены](comparison/card-workflow-2.19.6.md#два-снимка-в-одной-карточке). Изменились оригинал и две соседние карточки. После четырёх отмен файл восстановлен побайтово |
| PERF-008 | P0 | `PARTIAL` | Во время движения холста выполнить 111 пакетных правок и отмен. p95 ответа меньше 50 мс, обновления UI меньше 100 мс, p99 кадров меньше 16,7 мс | [Повторены 222 изменения](measurements.md#контроль-после-правок-фотографий-и-типографики). p95 правки 43,05 мс, окна 76 мс, p99 кадров до 16,67 мс. В предыдущем прогоне p99 доходил до 16,82 мс. Чтение другим клиентом занимает 78,12 мс на p95 |

**Продолжение.** Ближайшие проверки касаются выбора вложенных компонентов, отзывчивости редактора на полной странице и сохранения редактируемых фотографий при обмене. Дополнительные комбинации токенов, обводок и устаревших форматов отложены до подтверждения потери данных.

## Срез прототипа 0.1.0 на Windows

Под «проверено» здесь понимается воспроизведённый сценарий в Etch. Для численных сравнений с Penpot есть [замеры](measurements.md) и [отчёт о переносе](migration.md). Полная попарная сверка каждого меню, сочетания клавиш и состояния интерфейса ещё предстоит.

| Область | Что проверено | Где повторить |
| --- | --- | --- |
| Окно и холст | Две темы, переключение страниц, виртуализированное дерево, выбор нескольких вложенных слоёв, перемещение и отмена при дробном масштабе, направляющие и сетки | [Окно и жесты](../crates/desktop/src/worker.rs), [геометрия](../crates/core/src/scene.rs) |
| Кривые и оформление | Ручки кубической кривой, соединение и разрезание контуров, булевы группы, векторная и растровая маски, градиенты, скругления, тень и размытие | [Узлы](../crates/core/src/vector/nodes.rs), [объединения](../crates/core/src/combination.rs), [графический вывод](../crates/exchange/src/render.rs) |
| Текст и изображения | Кириллица, разные начертания в одном слое, переносы, кадрирование, экспорт и отмена, предупреждение о подмене шрифта | [Текст](../crates/core/src/text.rs), [медиа](../crates/core/src/media.rs), [вывод текста](../crates/exchange/src/render/typography.rs) |
| Вёрстка и компоненты | Вложенные Flex и Grid на трёх ширинах, ограничения при изменении размера, варианты, смена оригинала и локальный текст | [Раскладка](../crates/core/src/layout.rs), [компоненты](../crates/core/src/component.rs) |
| Ресурсы | Два документа, проверка доступа к библиотеке, принятие выбранной ревизии, отключение, темы и алиасы | [Связи](../crates/core/src/library.rs), [токены](../crates/core/src/tokens.rs), [сценарии с агентом](../tests/mcp.rs) |
| Прототип и инспектор | Несколько потоков, возврат, таймер, анимация, перекрытия, прокрутка, расстояния, CSS и SVG, ограничения показа | [Проигрыватель](../crates/desktop/src/player.rs), [осмотр](../crates/desktop/src/inspect.rs), [оконные сценарии](../crates/desktop/src/worker.rs) |
| Обмен файлами | Импорт v3, SVG и `.etch`, отдельные объекты и листы PDF, размеры PNG, JPEG, WebP, SVG, выгрузка в ZIP | [Импорт](../crates/exchange/src/penpot.rs), [копии](../tests/portable.rs), [экспорт](../tests/export.rs) |
| Команда и совместная работа | Два реальных окна и MCP, курсоры, смена роли, отзыв, изоляция проектов, отмена с сохранением чужих правок, переподключение | [Командные тесты](../tests/team.rs), [локальный хост](team.md) |
| Комментарии, MCP и версии | Ссылка и перенос метки, исправление своего ответа, правка по комментарию, повтор запроса, отмена и восстановление с сохранением обсуждений | [Пошаговая проверка](mcp.md), [процессы MCP](../tests/mcp.rs) |
| Развёртывание | SQLite, отдельный PostgreSQL 15, резервная копия во время работы и восстановление на чистой установке с сохранением медиа и прав | [Инструкция](team.md), [резервное копирование](../crates/server/src/storage/backup.rs) |

### Известные различия

- Клиент использует egui и wgpu. Расположение части инструментов, настройки и сочетания клавиш отличаются. На macOS проверены запуск окна и маршрут камеры, для ввода использованы тесты egui. Остаются проверки с VoiceOver, раскладками и системными диалогами, а также нативный прогон на Linux.
- Текст и изображения могут отличаться при растеризации. Нужны одинаковые шрифты. Доски и фигуры поддерживают до 16 заливок и 16 обводок. Токены цвета и толщины связаны с верхней краской и первой обводкой. На фрагменте текста поддерживается одна заливка, сплошная или градиентная. Во время ввода возможна замена градиента однотонным цветом до подтверждения. Обводка букв ограничена текстовой рамкой. Для переноса растровой обводки в другой документ скопируй весь слой вместе с изображением. Для предпросмотра эффектов и градиентов действуют отдельные ограничения разрешения.
- Сервис использует локальные профили и приглашения, одну команду на хост. Удалённое подключение требует защищённого канала. Проверены независимые процессы на одной машине. Установки на разных машинах, единый вход и управление учётными записями Penpot в эти проверки не входят.
- Права на осмотр и экспорт ограничивают штатные команды. Клиент режима показа получает модель для отрисовки. Приватный макет следует передавать только доверенным получателям.
- Сохраняются поддерживаемые данные плагинов. Установка расширений, исполнение стороннего кода, вебхуки и привязка компонентов к исходникам остаются за пределами проверенного прототипа.

## Проверка на macOS с PostgreSQL 19

Для сравнения команд использованы [просмотр Penpot 2.18.7](https://github.com/penpot/penpot/blob/2.18.7/frontend/src/app/main/data/viewer/shortcuts.cljs#L17-L94), [масштаб редактора](https://github.com/penpot/penpot/blob/2.18.7/frontend/src/app/main/data/workspace/zoom.cljs#L164-L185) и [руководство по режиму просмотра](https://help.penpot.app/user-guide/prototyping-testing/testing-view-mode/). В Etch сценарии ввода проверяются через [окно egui](../crates/desktop/src/worker.rs). Визуальная идентичность всех состояний с Penpot на macOS не проверялась.

| Сценарий | Результат в Etch |
| --- | --- |
| Подсказки | Кнопки и меню используют обозначения платформы. В окне egui проверены отправка ответа по Cmd+Enter на macOS и Ctrl+Enter на Windows, а также копирование свойств с клавишами Option+Cmd и Ctrl+Alt |
| Масштаб и переход | Просмотр начинается в 100%. Доступны вписывание, заполнение, подгонка по ширине или высоте и ручное изменение масштаба. При переходе между страницами обновляются доски и потоки назначения. Возврат восстанавливает прокрутку. Переход в редактор открывает текущую доску |
| Интерактивные области | Подсветка на полсекунды после нажатия, постоянно или никогда. Импорт различает отсутствие заливки и прозрачную область нажатия. При нажатии на незалитый контейнер учитывается геометрия его детей |
| Обсуждение | В просмотре видны ветки текущей доски. Доступны создание, ответ, ссылка, исправление и закрытие с проверкой прав. Навигация прототипа при вводе текста не срабатывает. Перенос метки доступен в редакторе |
| Осмотр | Дерево и свойства открываются по сторонам от доски. Выбор нескольких слоёв через Shift, выделение текущей доски и содержимого, размеры общей рамки, расстояния и копирование SVG. При выходе через Esc сохраняются камера и выделение редактора. Роль `spectator` не открывает обсуждения, осмотр и редактор |
| Холст | Лупа по Z, клавиши + и − у указателя с шагом 1,3. Команды Shift+1 и Shift+2 учитывают отступы в 160 и 40 единиц макета. Вход по F приближает выбранные ветви и снимает выделение, повторное F возвращает камеру и выбор. Новые объекты попадают в [область изоляции](https://github.com/penpot/penpot/blob/2.18.7/frontend/src/app/main/data/workspace/selection.cljs#L583-L650). Ручной масштаб от 1% до 20 000% |
| Оформление | [Импорт обводок](../crates/exchange/src/penpot/strokes.rs), [редактирование](../crates/desktop/src/panels/inspector/strokes.rs) и [экспорт](../crates/exchange/src/render/strokes.rs) градиентов, изображений, разных толщин сторон и букв. В этой сборке при неодинаковой толщине линия рисовалась сплошной. Для текущей сборки см. [сравнение пунктира][outline-proof]. У текста есть отдельные градиенты диапазонов |
| Рабочий файл | Повторный импорт v3 с локальными шрифтами без принятия потерь, сверка структуры, резервная копия и восстановление в пустую базу. [Условия и замеры](measurements.md#macos-и-postgresql-19) |

### Контрольная доска 640×480

В локальном Penpot 2.18.7 в Chrome 159.0.8154.113 при 1600×1000 создана белая доска с прямоугольником 170×85 в точке (85, 84), заливкой `#B1B2B5` и внутренней чёрной линией. Стрелка вправо изменила X на 86, отмена вернула 85. После Shift+1 масштаб округляется до 100%, после Shift+2 или F — до 386%. В изоляции + даёт 501%, выход возвращает 100% и выбор прямоугольника. В Etch проверяется точный коэффициент для ширины 964, включая отступы в [координатах макета](https://github.com/penpot/penpot/blob/2.18.7/common/src/app/common/geom/align.cljc). В просмотре Penpot два нажатия F дали 198,33% и 250%, Shift+0 вернул 100%, + и − дали 130% и 100%. В осмотре выбраны прямоугольник и вся доска. Высота верхней панели Etch отличается, коэффициент вписывания зависит от доступной области.

Из Penpot скачан отдельный v3 для каждого оформления. После импорта в пустую базу PostgreSQL сравнивались снимок области доски в режиме просмотра Penpot при 100% и PNG Etch при 1×. Для отдельных сторон в Penpot включены [флаг `enable-stroke-per-side`](https://github.com/penpot/penpot/blob/2.18.7/frontend/src/app/main/ui/workspace/sidebar/options/menus/stroke.cljs#L144-L187) и WebAssembly. Из 307 200 пикселей считались все, где различается хотя бы один канал RGBA. Максимум указан по одному каналу на шкале 0–255.

| Внутренняя обводка | Рендерер Penpot | Различаются | Максимум | Снимки 1× |
| --- | --- | ---: | ---: | --- |
| Чёрная 5 | SVG | 0 | 0 | [Penpot](comparison/penpot-solid.png) · [Etch](comparison/etch-solid.png) |
| Вертикальный чёрный градиент с непрозрачностью от 100% до 0%, толщина 5 | SVG | 1103 | 1 | [Penpot](comparison/penpot-gradient.png) · [Etch](comparison/etch-gradient.png) |
| Тот же градиент, стороны 5, 12, 16, 3 от верхней по часовой стрелке | WebAssembly | 2487 | 79 | [Penpot](comparison/penpot-sides.png) · [Etch](comparison/etch-sides.png) |
| Растровая, толщина 9, источником служит PNG первого примера | WebAssembly | 57 | 4 | [Penpot](comparison/penpot-image.png) · [Etch](comparison/etch-image.png) |

На третьем примере все 334 пикселя с разницей выше двух находятся на внешнем крае линии. [Penpot WebAssembly](https://github.com/penpot/penpot/blob/2.18.7/render-wasm/src/render/fills.rs#L185-L193) уменьшает подложку на один экранный пиксель при внутренней обводке. Etch сохраняет заливку под полупрозрачным краем, как в примере с SVG. Сравнение касается только этих макетов и масштаба.

К последнему примеру добавлен текст «Test Penpot» шрифтом Source Sans Pro 44 с вертикальным градиентом и внутренней красной обводкой толщиной 1. В SVG Penpot обе надписи стоят на Y = 292, их X относительно доски равны 122 и 206,640625. В v3 у пробела нет собственного блока позиции. Etch сопоставляет название шрифта с локальной гарнитурой, сохраняет обе позиции и заполняет промежуток шириной 8,859375. Расхождение X в SVG меньше 0,00001. В сравнении PNG с режимом SVG отличаются 2623 пикселя в области текста и 454 в области прямоугольника. Снимки 1× — [Penpot](comparison/penpot-text.png) · [Etch](comparison/etch-text.png). Видны различия растеризации букв и обрезки изображения. При сравнении прямоугольника с [режимом WebAssembly](comparison/penpot-text-wasm.png) остаются 57 пикселей с максимальной разницей в 4.

## Как фиксировать результат

Для каждого сценария сохраняем версии, платформу, исходный пример, шаги, ожидаемый и фактический результат. Для визуальных различий прикладываем снимки одного масштаба. Для изменений документа дополнительно сверяем структуру после повторного открытия. Отклонения от поведения Penpot перечисляем явно.

Сравниваем с [редактором](https://help.penpot.app/user-guide/designing/), [прототипами](https://help.penpot.app/user-guide/prototyping-testing/), [инспектором](https://help.penpot.app/user-guide/dev-tools/), [командами](https://help.penpot.app/user-guide/account-teams/) и [MCP](https://help.penpot.app/mcp/).
