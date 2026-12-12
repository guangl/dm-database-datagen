//! Resolve parent columns and represent each foreign-key tuple by one dimension.
use anyhow::{Context, Result, ensure};

use super::super::Reference;
use super::{TablePlan, ceil_cap};
use crate::model::{ForeignKey, Table};

pub(super) struct Dimension {
    pub(super) columns: Vec<usize>,
    pub(super) card: usize,
    pub(super) capacity: usize,
}

pub(super) fn indices(table: &Table, names: &[String]) -> Result<Vec<usize>> {
    let mut seen = std::collections::HashSet::new();
    ensure!(
        names.iter().all(|name| seen.insert(name)),
        "{} 的键包含重复列 {names:?}",
        table.name
    );
    names
        .iter()
        .map(|name| {
            table
                .columns
                .iter()
                .position(|c| c.name == *name)
                .with_context(|| format!("{} 缺少列 {name}", table.name))
        })
        .collect()
}

pub(super) fn resolve(
    index: usize,
    parents: &[usize],
    tables: &[Table],
    plans: &mut [TablePlan],
) -> Result<Vec<Dimension>> {
    let table = &tables[index];
    let mut dimensions = Vec::new();
    for (fk, &parent) in table.foreign_keys.iter().zip(parents) {
        dimensions.push(reference(index, fk, parent, tables, plans)?);
    }
    let plan = &mut plans[index];
    for (column, col) in plan.columns.iter().enumerate() {
        if col.reference.is_none() {
            dimensions.push(Dimension {
                columns: vec![column],
                card: col.card,
                capacity: col.domain.capacity().min(plan.count).max(1),
            });
        }
    }
    Ok(dimensions)
}

fn reference(
    index: usize,
    fk: &ForeignKey,
    parent: usize,
    tables: &[Table],
    plans: &mut [TablePlan],
) -> Result<Dimension> {
    let table = &tables[index];
    let columns = indices(table, &fk.columns)?;
    let parent_columns = indices(&tables[parent], &fk.parent_columns)?;
    ensure!(
        !columns.is_empty() && columns.len() == parent_columns.len(),
        "{} 外键列对不完整",
        table.name
    );

    // All referenced columns share the same ordinal. Only the non-null prefix
    // of every parent column is available, even for nullable UNIQUE keys.
    let parent_plan = &mut plans[parent];
    let mut available = parent_plan.count;
    for &column in &parent_columns {
        let col = &mut parent_plan.columns[column];
        col.protected = true;
        available = available.min(parent_plan.count - col.nulls);
    }

    let plan = &mut plans[index];
    ensure!(
        columns.iter().all(|&c| plan.columns[c].reference.is_none()),
        "{} 存在共享列的多个外键",
        table.name
    );
    if available == 0 && plan.count > 0 {
        ensure!(
            columns.iter().all(|&c| table.columns[c].nullable
                && !table.primary_key.contains(&table.columns[c].name)),
            "{} 的外键引用 {}，但父表没有非空键值",
            table.name,
            fk.parent
        );
        for &c in &columns {
            plan.columns[c].nulls = plan.count;
        }
    }
    let observed = if columns.len() == 1 {
        table.columns[columns[0]].distinct
    } else {
        table
            .indexes
            .iter()
            .find(|x| x.columns == fk.columns)
            .and_then(|x| x.distinct)
    };
    let capacity = available.min(plan.count).max(1);
    let card = observed.map_or(capacity, ceil_cap).clamp(1, capacity);
    for (&c, column) in columns.iter().zip(parent_columns) {
        let col = &mut plan.columns[c];
        col.protected = true;
        col.card = card;
        col.reference.get_or_insert(Reference {
            table: parent,
            column,
            composite: columns.len() > 1,
        });
    }
    Ok(Dimension {
        columns,
        card,
        capacity,
    })
}
